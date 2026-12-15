//! Tick schedules for LOD and staggered multi-tree updates.

use std::num::NonZeroU64;

use playact::schedule::{TickSchedule, TickScheduler};

fn interval(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).expect("non-zero interval")
}

#[test]
fn schedule_reports_due_frames_and_offsets() {
    let every_two = TickSchedule::every(interval(2));
    assert!(every_two.due(0));
    assert!(!every_two.due(1));
    assert!(every_two.due(2));
    assert!(every_two.due(4));

    let offset = TickSchedule::with_offset(interval(3), 2);
    assert!(!offset.due(0));
    assert!(!offset.due(1));
    assert!(offset.due(2));
    assert!(!offset.due(3));
    assert!(offset.due(5));
    assert_eq!(offset.offset(), 2);
    assert_eq!(offset.interval().get(), 3);
}

#[test]
fn next_due_finds_the_next_matching_frame() {
    let schedule = TickSchedule::with_offset(interval(4), 3);
    assert_eq!(schedule.next_due(0), 3);
    assert_eq!(schedule.next_due(3), 3);
    assert_eq!(schedule.next_due(4), 7);
    assert_eq!(schedule.next_due(7), 7);
    assert_eq!(schedule.next_due(8), 11);

    let every = TickSchedule::every(interval(1));
    assert_eq!(every.next_due(5), 5);
}

#[test]
fn scheduler_tracks_frames_and_due_slots() {
    let mut scheduler = TickScheduler::new();
    assert_eq!(scheduler.frame(), 0);
    assert!(scheduler.is_empty());

    let always = scheduler.register(TickSchedule::every(interval(1)));
    let slow = scheduler.register(TickSchedule::with_offset(interval(3), 1));
    let even = scheduler.register(TickSchedule::every(interval(2)));
    assert_eq!(scheduler.len(), 3);
    assert_eq!(
        scheduler.slot_schedule(always),
        Some(TickSchedule::every(interval(1)))
    );
    assert_eq!(scheduler.slot_schedule(99), None);

    let due: Vec<usize> = scheduler.due_slots().collect();
    assert_eq!(due, vec![always, even]);
    assert_eq!(scheduler.next_due_frame(), Some(0));

    scheduler.advance();
    assert_eq!(scheduler.frame(), 1);
    let due: Vec<usize> = scheduler.due_slots().collect();
    assert_eq!(due, vec![always, slow]);
    assert_eq!(scheduler.next_due_frame(), Some(1));

    scheduler.advance();
    let due: Vec<usize> = scheduler.due_slots().collect();
    assert_eq!(due, vec![always, even]);
    assert_eq!(scheduler.next_due_frame(), Some(2));

    scheduler.advance();
    let due: Vec<usize> = scheduler.due_slots().collect();
    assert_eq!(due, vec![always]);

    let empty = TickScheduler::new();
    assert_eq!(empty.next_due_frame(), None);
}

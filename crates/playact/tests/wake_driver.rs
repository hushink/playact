//! Wake driver helpers built on `WakeHint` and `WakeSignal`.

use std::time::Duration;

use playact::WakeSignal;
use playact::prelude::*;
use playact::wake::{WakeDriver, WakeOutcome};

static EVENTS: EventKey<u32> = playact::event_key!("wake_driver_events");

#[test]
fn polling_hints_return_immediately() {
    let driver = WakeDriver::new();
    let generation = driver.generation();
    assert_eq!(
        driver.wait(WakeHint::poll(), Duration::ZERO, generation),
        WakeOutcome::Immediate
    );
    assert_eq!(
        driver.wait(
            WakeHint {
                poll: false,
                deadline: None,
                on_event: false,
            },
            Duration::ZERO,
            generation
        ),
        WakeOutcome::Immediate
    );
}

#[test]
fn deadline_waits_return_deadline_elapsed() {
    let driver = WakeDriver::new();
    let generation = driver.generation();
    let start = std::time::Instant::now();
    let outcome = driver.wait(
        WakeHint {
            poll: false,
            deadline: Some(Duration::from_millis(10)),
            on_event: false,
        },
        Duration::ZERO,
        generation,
    );
    assert_eq!(outcome, WakeOutcome::DeadlineElapsed);
    assert!(start.elapsed() >= Duration::from_millis(5));

    // A deadline already in the past returns without sleeping.
    let start = std::time::Instant::now();
    let outcome = driver.wait(
        WakeHint {
            poll: false,
            deadline: Some(Duration::from_millis(5)),
            on_event: false,
        },
        Duration::from_millis(50),
        generation,
    );
    assert_eq!(outcome, WakeOutcome::DeadlineElapsed);
    assert!(start.elapsed() < Duration::from_millis(5));
}

#[test]
fn event_wait_returns_notified_and_handles_races() {
    let driver = WakeDriver::new();
    let signal = driver.signal();
    let generation = driver.generation();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        signal.notify();
    });
    let outcome = driver.wait(
        WakeHint {
            poll: false,
            deadline: None,
            on_event: true,
        },
        Duration::ZERO,
        generation,
    );
    assert_eq!(outcome, WakeOutcome::Notified);
    handle.join().expect("thread");

    // A notification that already happened before wait returns `Notified`
    // immediately, even with a far-future deadline.
    let driver = WakeDriver::new();
    let observed = driver.generation();
    driver.signal().notify();
    let start = std::time::Instant::now();
    let outcome = driver.wait(
        WakeHint {
            poll: false,
            deadline: Some(Duration::from_secs(10)),
            on_event: true,
        },
        Duration::ZERO,
        observed,
    );
    assert_eq!(outcome, WakeOutcome::Notified);
    assert!(start.elapsed() < Duration::from_millis(100));
}

#[test]
fn event_notification_before_deadline_wins_over_timeout() {
    let driver = WakeDriver::new();
    let signal = driver.signal();
    let observed = driver.generation();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        signal.notify();
    });
    let outcome = driver.wait(
        WakeHint {
            poll: false,
            deadline: Some(Duration::from_secs(5)),
            on_event: true,
        },
        Duration::ZERO,
        observed,
    );
    assert_eq!(outcome, WakeOutcome::Notified);
    handle.join().expect("thread");
}

#[test]
fn installed_driver_is_notified_by_event_pushes() {
    let driver = WakeDriver::new();
    let signal = driver.signal();
    let mut board = Blackboard::new();
    driver.install(&mut board);
    let observed = signal.generation();
    {
        let mut world = ();
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        EVENTS.push(&mut ctx, 1);
    }
    assert!(signal.generation() > observed);

    // Explicit notify also wakes a plain WakeSignal.
    let plain = WakeSignal::new();
    let observed = plain.generation();
    plain.notify();
    assert!(plain.wait_for_change(observed, Some(Duration::ZERO)));
}

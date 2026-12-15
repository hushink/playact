//! Reproducible microbenchmark comparing Playact with `bonsai-bt`.
//!
//! The harness is intentionally small and lives outside the main workspace so
//! the engine keeps zero third-party dependencies. Both engines run the same
//! shape:
//!
//! - a memoryless/reactive sequence of 16 succeeding leaves ending in a leaf
//!   that stays `Running` (so every tick walks all 17 leaves);
//! - a memoryless/reactive selector of 7 failing leaves ending in a leaf that
//!   stays `Running` (so every tick walks all 8 leaves).

use std::hint::black_box;
use std::time::{Duration, Instant};

use bonsai_bt as bb;
use playact as pa;

const BATCH: u64 = 64;

#[derive(Clone, Copy)]
enum Act {
    Work,
    Fail,
}

struct BenchSettings {
    warmup: Duration,
    measure: Duration,
}

impl BenchSettings {
    fn full() -> Self {
        Self {
            warmup: Duration::from_millis(100),
            measure: Duration::from_millis(300),
        }
    }

    fn quick() -> Self {
        Self {
            warmup: Duration::from_millis(10),
            measure: Duration::from_millis(50),
        }
    }
}

fn bench(settings: &BenchSettings, mut op: impl FnMut()) -> f64 {
    let warmup_deadline = Instant::now() + settings.warmup;
    while Instant::now() < warmup_deadline {
        for _ in 0..BATCH {
            op();
        }
    }

    let mut iterations = 0_u64;
    let start = Instant::now();
    while start.elapsed() < settings.measure {
        for _ in 0..BATCH {
            op();
        }
        iterations += BATCH;
    }
    let elapsed = start.elapsed();
    elapsed.as_secs_f64() * 1e9 / iterations as f64
}

fn playact_sequence() -> pa::BehaviorTree<()> {
    let mut children: Vec<pa::BoxedNode<()>> = (0..16)
        .map(|_| Box::new(pa::Action::new("step", |_| pa::Status::Success)) as pa::BoxedNode<()>)
        .collect();
    children.push(Box::new(pa::Action::new("hold", |_| pa::Status::Running)));
    pa::BehaviorTree::new(Box::new(pa::ReactiveSequence::new(children)))
}

fn playact_selector() -> pa::BehaviorTree<()> {
    let mut children: Vec<pa::BoxedNode<()>> = (0..7)
        .map(|_| Box::new(pa::Condition::new("miss", |_| false)) as pa::BoxedNode<()>)
        .collect();
    children.push(Box::new(pa::Action::new("hold", |_| {
        pa::Status::Running
    })));
    pa::BehaviorTree::new(Box::new(pa::ReactiveSelector::new(children)))
}

fn bonsai_sequence() -> bb::BT<Act, ()> {
    let mut children: Vec<bb::Behavior<Act>> = (0..16)
        .map(|_| bb::Action(Act::Work))
        .collect();
    children.push(bb::WaitForever);
    bb::BT::new(bb::Sequence(children).memory(false), ())
}

fn bonsai_selector() -> bb::BT<Act, ()> {
    let mut children: Vec<bb::Behavior<Act>> = (0..7).map(|_| bb::Action(Act::Fail)).collect();
    children.push(bb::WaitForever);
    bb::BT::new(bb::Select(children).memory(false), ())
}

fn tick_bonsai(bt: &mut bb::BT<Act, ()>, event: &bb::Event) {
    let mut actions = |args: bb::ActionArgs<'_, bb::Event, Act>, _: &mut ()| {
        match *args.action {
            Act::Work => (bb::Success, 0.0),
            Act::Fail => (bb::Failure, 0.0),
        }
    };
    let _ = bt.tick(event, &mut actions);
}

fn main() {
    let quick = std::env::args().any(|arg| arg == "--quick");
    let settings = if quick {
        BenchSettings::quick()
    } else {
        BenchSettings::full()
    };

    println!("cross-engine benchmark: playact vs bonsai-bt 0.14.0");
    println!(
        "mode: {} (warmup {:?}, measure {:?}, batch {BATCH})",
        if quick { "quick" } else { "full" },
        settings.warmup,
        settings.measure
    );
    println!(
        "{:<24} {:>15} {:>15} {:>10}",
        "case", "playact", "bonsai-bt", "ratio"
    );

    let mut pa_seq = playact_sequence();
    let mut pa_sel = playact_selector();
    let mut world = ();
    let pa_seq_ns = bench(&settings, || {
        black_box(pa_seq.tick(&mut world, pa::Time::ZERO));
    });
    let pa_sel_ns = bench(&settings, || {
        black_box(pa_sel.tick(&mut world, pa::Time::ZERO));
    });

    let event: bb::Event = bb::UpdateArgs { dt: 0.0 }.into();
    let mut bb_seq = bonsai_sequence();
    let mut bb_sel = bonsai_selector();
    let bb_seq_ns = bench(&settings, || {
        tick_bonsai(&mut bb_seq, &event);
    });
    let bb_sel_ns = bench(&settings, || {
        tick_bonsai(&mut bb_sel, &event);
    });

    for (name, pa_ns, bb_ns) in [
        ("sequence_16_reactive", pa_seq_ns, bb_seq_ns),
        ("selector_8_fallback", pa_sel_ns, bb_sel_ns),
    ] {
        println!(
            "{name:<24} {:>11.1} ns {:>11.1} ns {:>9.2}x",
            pa_ns,
            bb_ns,
            pa_ns / bb_ns
        );
    }
}

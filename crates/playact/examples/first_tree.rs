//! A minimal complete tree used by the onboarding guide.
//!
//! Run:
//!
//! ```text
//! cargo run -p playact --example first_tree
//! ```
//!
//! The tree is a `ReactiveSelector` with three priorities:
//!
//! 1. drink a potion when HP is low;
//! 2. attack while the enemy is alive;
//! 3. idle and regenerate otherwise.
//!
//! The example prints one line per tick and asserts that the enemy is
//! defeated. See `docs/guide.md` for a walkthrough.

use playact::prelude::*;

struct World {
    hp: i32,
    enemy_hp: i32,
    potions: u8,
    attacks: u32,
}

fn main() -> Result<(), BuildError> {
    let mut tree = BehaviorTreeBuilder::<World>::new("first_tree")
        .reactive_selector(|b| {
            // Priority 1: emergency healing.
            b.sequence(|b| {
                b.condition("low_hp", |ctx: &Context<'_, World>| {
                    let world = ctx.world_ref();
                    world.hp < 35 && world.potions > 0
                })
                .action("drink_potion", |ctx| {
                    let world = ctx.world();
                    world.potions -= 1;
                    world.hp = (world.hp + 25).min(100);
                    println!("drink potion -> hp={}, potions={}", world.hp, world.potions);
                    Status::Success
                })
            })
            // Priority 2: keep attacking while the enemy is alive.
            .sequence(|b| {
                b.condition("enemy_alive", |ctx: &Context<'_, World>| {
                    ctx.world_ref().enemy_hp > 0
                })
                .action("attack", |ctx| {
                    let world = ctx.world();
                    world.enemy_hp = (world.enemy_hp - 20).max(0);
                    world.attacks += 1;
                    println!(
                        "attack -> enemy_hp={}, attacks={}",
                        world.enemy_hp, world.attacks
                    );
                    Status::Success
                })
            })
            // Priority 3: nothing to do.
            .action("idle", |ctx| {
                let world = ctx.world();
                world.hp = (world.hp + 2).min(100);
                println!("idle -> hp={}", world.hp);
                Status::Success
            })
        })
        .build()?;

    let mut world = World {
        hp: 30,
        enemy_hp: 60,
        potions: 1,
        attacks: 0,
    };

    for frame in 0..10 {
        let time = Time::from_millis(frame * 100, 100);
        let status = tree.tick(&mut world, time);
        println!(
            "frame {frame}: status={status:?}, hp={}, enemy_hp={}",
            world.hp, world.enemy_hp
        );
    }

    assert_eq!(world.enemy_hp, 0, "the enemy should be defeated");
    assert_eq!(world.attacks, 3, "three 20-damage attacks finish 60 HP");
    Ok(())
}

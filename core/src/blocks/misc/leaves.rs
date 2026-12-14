// LeavesBlock (and TintedParticleLeavesBlock, UntintedParticleLeavesBlock and
// MangroveLeavesBlock, which add particles and bonemeal only): the distance
// to the nearest log, kept by scheduled ticks. randomTick (decay) never runs.

use crate::blocks::shapes::common::schedule_water_tick;
use crate::blocks::{Behaviour, NONE};
use crate::dir::{Dir, Pos, ALL};
use crate::level::{Level, PRIORITY_NORMAL, UPDATE_ALL};
use crate::registry::State;

pub const BEHAVIOUR: Behaviour = Behaviour { update_shape: Some(update_shape), tick: Some(tick), ..NONE };

// LeavesBlock.TICK_DELAY.
const TICK_DELAY: i32 = 1;

// LeavesBlock.getOptionalDistanceAt orElse 7 (LeavesBlock.getDistanceAt): a
// log is 0, a state with the DISTANCE property (a leaves block) has its
// value, any other 7. (Scaffolding's distance is another property.)
#[inline(always)]
fn distance_at(l: &Level, neighbor: State) -> i32 {
    l.blocks.leaf_distance[neighbor as usize] as i32
}

// LeavesBlock.updateShape: a waterlogged leaf schedules a water tick. The block ticks to recompute its distance unless the
// neighbour is a log and the distance is already 1.
fn update_shape(l: &mut Level, state: State, pos: Pos, _direction: Dir, _neighbor_pos: Pos, neighbor: State) -> State {
    schedule_water_tick(l, state, pos);
    let i = distance_at(l, neighbor) + 1;
    if i != 1 || distance_at(l, state) != 1 {
        l.schedule_tick(pos, l.block(state), TICK_DELAY, PRIORITY_NORMAL);
    }
    state
}

// LeavesBlock.updateDistance.
fn update_distance(l: &mut Level, state: State, pos: Pos) -> State {
    let mut i = 7;
    for dir in ALL {
        let neighbor = l.get(pos.relative(dir));
        let d = distance_at(l, neighbor) + 1;
        if d < i {
            i = d;
            if i == 1 {
                break;
            }
        }
    }
    // distance property values are ["1","2","3","4","5","6","7"] -> index = i - 1.
    l.reg.with(state, l.blocks.leaf_distance_prop, (i - 1) as u16)
}

// LeavesBlock.tick.
fn tick(l: &mut Level, state: State, pos: Pos) {
    let updated = update_distance(l, state, pos);
    l.set(pos, updated, UPDATE_ALL);
}

use crate::world::PlayerState;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SurvivalUpdate {
    pub sync_health: bool,
    pub died: bool,
}

pub fn add_exhaustion(state: &mut PlayerState, amount: f32) {
    if state.game_mode == 0 && state.health > 0.0 {
        state.exhaustion = (state.exhaustion + amount).clamp(0.0, 40.0);
    }
}

pub fn tick(state: &mut PlayerState) -> SurvivalUpdate {
    if state.game_mode != 0 || state.health <= 0.0 {
        return SurvivalUpdate::default();
    }
    let mut update = SurvivalUpdate::default();
    if state.exhaustion >= 4.0 {
        state.exhaustion -= 4.0;
        if state.saturation > 0.0 {
            state.saturation = (state.saturation - 1.0).max(0.0);
        } else {
            state.food = (state.food - 1).max(0);
        }
        update.sync_health = true;
    }

    if state.food >= 18 && state.health < 20.0 {
        state.food_tick_timer += 1;
        if state.food_tick_timer >= 80 {
            state.food_tick_timer = 0;
            state.health = (state.health + 1.0).min(20.0);
            add_exhaustion(state, 6.0);
            update.sync_health = true;
        }
    } else if state.food <= 0 {
        state.food_tick_timer += 1;
        if state.food_tick_timer >= 80 {
            state.food_tick_timer = 0;
            state.health = (state.health - 1.0).max(0.0);
            update.sync_health = true;
            update.died = state.health == 0.0;
        }
    } else {
        state.food_tick_timer = 0;
    }
    update
}

#[cfg(test)]
mod tests {
    use crate::{config::WorldConfig, world::World};

    use super::*;

    fn player() -> PlayerState {
        let world = World::open(WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-survival-{}", rand::random::<u64>())),
            ..WorldConfig::default()
        })
        .unwrap();
        let state = world.spawn_state();
        std::fs::remove_dir_all(world.root()).unwrap();
        state
    }

    #[test]
    fn exhaustion_consumes_saturation_before_food() {
        let mut state = player();
        state.exhaustion = 4.0;
        assert_eq!(
            tick(&mut state),
            SurvivalUpdate {
                sync_health: true,
                died: false,
            }
        );
        assert_eq!(state.saturation, 4.0);
        assert_eq!(state.food, 20);
        state.exhaustion = 4.0;
        state.saturation = 0.0;
        tick(&mut state);
        assert_eq!(state.food, 19);
        assert_eq!(state.exhaustion, 0.0);
    }

    #[test]
    fn natural_regeneration_heals_and_adds_exhaustion() {
        let mut state = player();
        state.health = 10.0;
        for _ in 0..79 {
            assert_eq!(tick(&mut state), SurvivalUpdate::default());
        }
        assert_eq!(state.health, 10.0);
        assert!(tick(&mut state).sync_health);
        assert_eq!(state.health, 11.0);
        assert_eq!(state.exhaustion, 6.0);
        assert_eq!(state.food_tick_timer, 0);
    }

    #[test]
    fn starvation_takes_four_seconds_and_can_kill() {
        let mut state = player();
        state.food = 0;
        state.saturation = 0.0;
        state.health = 1.0;
        for _ in 0..79 {
            tick(&mut state);
        }
        assert_eq!(state.health, 1.0);
        assert_eq!(
            tick(&mut state),
            SurvivalUpdate {
                sync_health: true,
                died: true,
            }
        );
        assert_eq!(state.health, 0.0);
        assert_eq!(tick(&mut state), SurvivalUpdate::default());
    }

    #[test]
    fn exhaustion_is_capped_and_survival_only() {
        let mut state = player();
        add_exhaustion(&mut state, 50.0);
        assert_eq!(state.exhaustion, 40.0);
        state.game_mode = 1;
        add_exhaustion(&mut state, 1.0);
        assert_eq!(state.exhaustion, 40.0);
        assert_eq!(tick(&mut state), SurvivalUpdate::default());
    }
}

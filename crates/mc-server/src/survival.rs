use mc_protocol::play;

use crate::{
    game_state::{Difficulty, GameMode, LevelState},
    world::PlayerState,
};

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

/// World settings that influence the survival tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurvivalRules {
    pub difficulty: Difficulty,
    pub natural_regeneration: bool,
}

impl Default for SurvivalRules {
    fn default() -> Self {
        Self {
            difficulty: Difficulty::Normal,
            natural_regeneration: true,
        }
    }
}

impl From<&LevelState> for SurvivalRules {
    fn from(level: &LevelState) -> Self {
        Self {
            difficulty: level.difficulty,
            natural_regeneration: level.rules.natural_regeneration(),
        }
    }
}

/// Run one survival tick (20 per second).
///
/// * Peaceful: health regenerates 1 hp/s and food refills (1 per half second)
///   when `naturalRegeneration` is on; hunger never drops food.
/// * Otherwise: regeneration at food >= 18 (if `naturalRegeneration`), and at
///   food 0 starvation hurts every 4 seconds: Easy stops at 10 hp, Normal at
///   1 hp, Hard can kill.
pub fn tick(state: &mut PlayerState, rules: SurvivalRules) -> SurvivalUpdate {
    if state.game_mode != 0 || state.health <= 0.0 {
        return SurvivalUpdate::default();
    }
    let mut update = SurvivalUpdate::default();
    let peaceful = rules.difficulty == Difficulty::Peaceful;
    if state.exhaustion >= 4.0 {
        state.exhaustion -= 4.0;
        if state.saturation > 0.0 {
            state.saturation = (state.saturation - 1.0).max(0.0);
            update.sync_health = true;
        } else if !peaceful {
            state.food = (state.food - 1).max(0);
            update.sync_health = true;
        }
    }

    if peaceful {
        if rules.natural_regeneration {
            // food_tick_timer counts 0..20 here.
            state.food_tick_timer += 1;
            if state.food_tick_timer % 10 == 0 && state.food < 20 {
                state.food += 1;
                update.sync_health = true;
            }
            if state.food_tick_timer >= 20 {
                state.food_tick_timer = 0;
                if state.health < 20.0 {
                    state.health = (state.health + 1.0).min(20.0);
                    update.sync_health = true;
                }
            }
        } else {
            state.food_tick_timer = 0;
        }
        return update;
    }

    if rules.natural_regeneration && state.food >= 20 && state.saturation > 0.0 && state.health < 20.0 {
        // Full hunger bar with saturation left: fast regeneration every 10 ticks
        // that burns `min(saturation, 6)` exhaustion (vanilla `FoodData`).
        state.food_tick_timer += 1;
        if state.food_tick_timer >= 10 {
            state.food_tick_timer = 0;
            let amount = state.saturation.min(6.0);
            state.health = (state.health + amount / 6.0).min(20.0);
            add_exhaustion(state, amount);
            update.sync_health = true;
        }
    } else if rules.natural_regeneration && state.food >= 18 && state.health < 20.0 {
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
            let can_starve = state.health > 10.0
                || rules.difficulty == Difficulty::Hard
                || (rules.difficulty == Difficulty::Normal && state.health > 1.0);
            if can_starve {
                state.health = (state.health - 1.0).max(0.0);
                update.sync_health = true;
                update.died = state.health == 0.0;
            }
        }
    } else {
        state.food_tick_timer = 0;
    }
    update
}

/// Switch a player's game mode and return the packets (id, payload) the client
/// needs: Game Event "change game mode" and Player Abilities (flying allowed in
/// creative/spectator, invulnerable, instabuild).
pub fn set_game_mode(state: &mut PlayerState, mode: GameMode) -> Vec<(i32, Vec<u8>)> {
    state.game_mode = mode.id();
    vec![
        (
            play::SERVER_GAME_EVENT_ID,
            play::encode_game_event(play::GAME_EVENT_CHANGE_GAME_MODE, f32::from(mode.id())),
        ),
        (
            play::SERVER_ABILITIES_ID,
            play::encode_abilities_flags(mode.ability_flags()),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use crate::{config::WorldConfig, world::World};

    use super::*;

    const RULES: SurvivalRules = SurvivalRules {
        difficulty: Difficulty::Normal,
        natural_regeneration: true,
    };

    fn with(difficulty: Difficulty, natural_regeneration: bool) -> SurvivalRules {
        SurvivalRules {
            difficulty,
            natural_regeneration,
        }
    }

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
            tick(&mut state, RULES),
            SurvivalUpdate {
                sync_health: true,
                died: false,
            }
        );
        assert_eq!(state.saturation, 4.0);
        assert_eq!(state.food, 20);
        state.exhaustion = 4.0;
        state.saturation = 0.0;
        tick(&mut state, RULES);
        assert_eq!(state.food, 19);
        assert_eq!(state.exhaustion, 0.0);
    }

    #[test]
    fn natural_regeneration_heals_and_adds_exhaustion() {
        let mut state = player();
        state.health = 10.0;
        state.saturation = 0.0;
        for _ in 0..79 {
            assert_eq!(tick(&mut state, RULES), SurvivalUpdate::default());
        }
        assert_eq!(state.health, 10.0);
        assert!(tick(&mut state, RULES).sync_health);
        assert_eq!(state.health, 11.0);
        assert_eq!(state.exhaustion, 6.0);
        assert_eq!(state.food_tick_timer, 0);
    }

    #[test]
    fn saturated_players_regenerate_fast_and_burn_saturation() {
        let mut state = player();
        state.health = 10.0;
        state.saturation = 6.0;
        for _ in 0..9 {
            tick(&mut state, RULES);
        }
        assert_eq!(state.health, 10.0);
        assert!(tick(&mut state, RULES).sync_health);
        assert_eq!(state.health, 11.0);
        assert_eq!(state.exhaustion, 6.0);
        // Food below 20 falls back to the slow 4 second heal.
        let mut hungry = player();
        hungry.health = 10.0;
        hungry.food = 19;
        for _ in 0..79 {
            tick(&mut hungry, RULES);
        }
        assert_eq!(hungry.health, 10.0);
    }

    #[test]
    fn starvation_takes_four_seconds_and_can_kill() {
        let hard = with(Difficulty::Hard, true);
        let mut state = player();
        state.food = 0;
        state.saturation = 0.0;
        state.health = 1.0;
        for _ in 0..79 {
            tick(&mut state, hard);
        }
        assert_eq!(state.health, 1.0);
        assert_eq!(
            tick(&mut state, hard),
            SurvivalUpdate {
                sync_health: true,
                died: true,
            }
        );
        assert_eq!(state.health, 0.0);
        assert_eq!(tick(&mut state, hard), SurvivalUpdate::default());
    }

    #[test]
    fn exhaustion_is_capped_and_survival_only() {
        let mut state = player();
        add_exhaustion(&mut state, 50.0);
        assert_eq!(state.exhaustion, 40.0);
        state.game_mode = 1;
        add_exhaustion(&mut state, 1.0);
        assert_eq!(state.exhaustion, 40.0);
        assert_eq!(tick(&mut state, RULES), SurvivalUpdate::default());
    }

    #[test]
    fn peaceful_regenerates_and_never_loses_food() {
        let mut state = player();
        let rules = with(Difficulty::Peaceful, true);
        state.health = 10.0;
        state.food = 5;
        state.exhaustion = 4.0;
        state.saturation = 0.0;
        tick(&mut state, rules);
        assert_eq!(state.food, 5);
        for _ in 0..19 {
            tick(&mut state, rules);
        }
        assert_eq!(state.health, 11.0);
        assert_eq!(state.food, 7);
    }

    #[test]
    fn starvation_depends_on_difficulty() {
        let run = |difficulty, health| {
            let mut state = player();
            state.food = 0;
            state.saturation = 0.0;
            state.health = health;
            let rules = with(difficulty, true);
            let mut died = false;
            for _ in 0..80 * 30 {
                died |= tick(&mut state, rules).died;
            }
            (state.health, died)
        };
        assert_eq!(run(Difficulty::Easy, 20.0), (10.0, false));
        assert_eq!(run(Difficulty::Normal, 20.0), (1.0, false));
        assert_eq!(run(Difficulty::Hard, 20.0), (0.0, true));
    }

    #[test]
    fn natural_regeneration_rule_disables_healing() {
        let mut state = player();
        state.health = 10.0;
        for _ in 0..200 {
            tick(&mut state, with(Difficulty::Normal, false));
        }
        assert_eq!(state.health, 10.0);
        let mut peaceful = player();
        peaceful.health = 10.0;
        for _ in 0..200 {
            tick(&mut peaceful, with(Difficulty::Peaceful, false));
        }
        assert_eq!(peaceful.health, 10.0);
    }

    #[test]
    fn set_game_mode_returns_event_and_abilities() {
        let mut state = player();
        let packets = set_game_mode(&mut state, GameMode::Creative);
        assert_eq!(state.game_mode, 1);
        assert_eq!(packets[0].0, play::SERVER_GAME_EVENT_ID);
        assert_eq!(
            packets[0].1,
            play::encode_game_event(play::GAME_EVENT_CHANGE_GAME_MODE, 1.0)
        );
        assert_eq!(packets[1].0, play::SERVER_ABILITIES_ID);
        assert_eq!(packets[1].1[0], 0x0d);
        let packets = set_game_mode(&mut state, GameMode::Survival);
        assert_eq!(packets[1].1[0], 0);
    }
}

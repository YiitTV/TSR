use uuid::Uuid;

use crate::{
    admin::AdminStore,
    world::{Dimension, World},
};

#[derive(Clone, Copy, Default)]
pub(crate) struct SpawnProtection(Option<Area>);

#[derive(Clone, Copy)]
struct Area {
    x: i32,
    z: i32,
    radius: u32,
}

impl SpawnProtection {
    pub(crate) fn for_player(
        world: &World,
        dimension: Dimension,
        radius: u32,
        admin: &AdminStore,
        uuid: Uuid,
    ) -> Self {
        if radius == 0 || dimension != Dimension::Overworld || !admin.spawn_protection_applies(uuid)
        {
            return Self::default();
        }
        let spawn = world.spawn_state();
        Self(Some(Area {
            x: spawn.x.floor() as i32,
            z: spawn.z.floor() as i32,
            radius,
        }))
    }

    pub(crate) fn contains(self, (x, _, z): (i32, i32, i32)) -> bool {
        self.0
            .is_some_and(|area| area.x.abs_diff(x).max(area.z.abs_diff(z)) <= area.radius)
    }

    pub(crate) fn is_active(self) -> bool {
        self.0.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorldConfig;

    #[test]
    fn square_includes_corners_and_boundary_at_any_height() {
        let protection = SpawnProtection(Some(Area {
            x: -40,
            z: 8,
            radius: 16,
        }));
        assert!(protection.contains((-56, -64, 24)));
        assert!(protection.contains((-24, 319, -8)));
        assert!(!protection.contains((-57, 64, 8)));
        assert!(!protection.contains((-40, 64, 25)));
        assert!(!protection.contains((i32::MAX, 64, i32::MIN)));
    }

    #[test]
    fn reads_current_overworld_spawn_and_operator_membership() {
        let path =
            std::env::temp_dir().join(format!("tsr-spawn-protection-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig {
            path: path.clone(),
            ..WorldConfig::default()
        })
        .unwrap();
        let admin = AdminStore::in_memory(false, 0);
        let operator = Uuid::from_u128(1);
        let visitor = Uuid::from_u128(2);
        let initial = world.spawn_state();
        let initial = (initial.x.floor() as i32, 64, initial.z.floor() as i32);
        let moved = (initial.0 - 40, 64, initial.2 + 40);
        let protection =
            |dim, radius, uuid| SpawnProtection::for_player(&world, dim, radius, &admin, uuid);

        assert!(!protection(Dimension::Overworld, 16, visitor).contains(initial));
        assert!(admin.add_op(operator, "Operator", Some(0)).unwrap());
        assert!(protection(Dimension::Overworld, 16, visitor).contains(initial));
        assert!(!protection(Dimension::Overworld, 16, operator).contains(initial));
        assert!(!protection(Dimension::Overworld, 0, visitor).contains(initial));
        assert!(!protection(Dimension::Nether, 16, visitor).contains(initial));
        assert!(!protection(Dimension::End, 16, visitor).contains(initial));

        world.set_world_spawn(moved.0, moved.1, moved.2, 0.0).unwrap();
        let relocated = protection(Dimension::Overworld, 16, visitor);
        assert!(relocated.contains(moved));
        assert!(!relocated.contains(initial));
        drop(world);
        std::fs::remove_dir_all(path).unwrap();
    }
}

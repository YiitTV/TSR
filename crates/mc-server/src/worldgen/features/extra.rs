//! Extension point for later feature types (trees, vegetation, ...).
//!
//! Register extra [`super::feature::Feature`] implementations here:
//!
//! ```ignore
//! r.register("tree", my_trees::Tree::create);
//! ```
//! Unregistered feature types are skipped when decorating.

use super::feature::Registry;

pub fn register(_r: &mut Registry) {}

/// Whether the surface vegetation of the vegetal decoration step (step 9) runs: trees, flowers,
/// grass and the other vanilla vegetation features (the legacy tree / plant code is gone).
pub const SURFACE_VEGETATION_FEATURES: bool = true;

/// Placed features of the vegetal decoration step that belong to caves (moss, clay pools, vines).
pub const UNDERGROUND_VEGETATION: &[&str] = &[
    "glow_lichen",
    "lush_caves_ceiling_vegetation",
    "cave_vines",
    "lush_caves_clay",
    "lush_caves_vegetation",
    "rooted_azalea_tree",
    "spore_blossom",
    "classic_vines_cave_feature",
];

/// Default filter for [`super::Decorator`]: which placed features run in which step.
pub fn default_filter(step: usize, name: &str) -> bool {
    if step == 9 && !SURFACE_VEGETATION_FEATURES {
        return UNDERGROUND_VEGETATION.contains(&name);
    }
    true
}

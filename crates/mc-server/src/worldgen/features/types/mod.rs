//! Built-in feature types.

pub mod dripstone;
pub mod geode;
pub mod misc;
pub mod monster_room;
pub mod ore;
pub mod patch;
pub mod sculk;
pub mod select;
pub mod tree;
pub mod vegetation;

use super::feature::Registry;

pub fn register(r: &mut Registry) {
    r.register("ore", ore::Ore::create);
    r.register("scattered_ore", ore::ScatteredOre::create);
    r.register("disk", misc::Disk::create);
    r.register("lake", misc::Lake::create);
    r.register("spring_feature", misc::Spring::create);
    r.register("underwater_magma", misc::UnderwaterMagma::create);
    r.register("freeze_top_layer", misc::FreezeTopLayer::create);
    r.register("blue_ice", misc::BlueIce::create);
    r.register("geode", geode::Geode::create);
    r.register("pointed_dripstone", dripstone::PointedDripstone::create);
    r.register("dripstone_cluster", dripstone::DripstoneCluster::create);
    r.register("large_dripstone", dripstone::LargeDripstone::create);
    r.register("monster_room", monster_room::MonsterRoom::create);
    r.register("multiface_growth", sculk::MultifaceGrowth::create);
    r.register("sculk_patch", sculk::SculkPatch::create);
    r.register("vegetation_patch", patch::VegetationPatch::create);
    r.register("waterlogged_vegetation_patch", patch::VegetationPatch::create_waterlogged);
    r.register("random_selector", select::RandomSelector::create);
    r.register("simple_random_selector", select::SimpleRandomSelector::create);
    r.register("random_boolean_selector", select::RandomBooleanSelector::create);
    r.register("random_patch", select::RandomPatch::create);
    r.register("flower", select::RandomPatch::create);
    r.register("no_bonemeal_flower", select::RandomPatch::create);
    r.register("simple_block", select::SimpleBlock::create);
    r.register("block_column", select::BlockColumn::create);
    r.register("tree", tree::Tree::create);
    r.register("seagrass", vegetation::Seagrass::create);
    r.register("kelp", vegetation::Kelp::create);
    r.register("sea_pickle", vegetation::SeaPickle::create);
    r.register("bamboo", vegetation::Bamboo::create);
    r.register("huge_red_mushroom", vegetation::HugeMushroom::create_red);
    r.register("huge_brown_mushroom", vegetation::HugeMushroom::create_brown);
    r.register("vines", vegetation::Vines::create);
    r.register("coral_tree", vegetation::Coral::create_tree);
    r.register("coral_claw", vegetation::Coral::create_claw);
    r.register("coral_mushroom", vegetation::Coral::create_mushroom);
    r.register("desert_well", vegetation::DesertWell::create);
    r.register("forest_rock", vegetation::ForestRock::create);
    r.register("fallen_tree", vegetation::FallenTree::create);
}

mod admin;
mod animals;
#[rustfmt::skip]
mod animal_spawn_data;
#[rustfmt::skip]
mod animal_variant_data;
mod anvil;
mod authentication;
mod beds;
mod biomes;
mod block_ticks;
mod brewing;
mod blocks;
#[allow(dead_code)]
mod aqua_mobs;
#[rustfmt::skip]
mod aqua_spawn_data;
mod chat;
mod chest_anim;
mod combat;
mod commands;
mod config;
mod container;
mod dispenser;
mod effects;
mod enchant;
#[rustfmt::skip]
mod enchant_data;
mod enchanting;
mod end;
mod end_dragon;
mod end_mobs;
mod end_portal;
mod entities;
mod entity_store;
mod experience;
mod fire;
mod farming;
mod random_ticks;
mod tree_grow;
mod bonemeal;
mod lightning;
mod furnace;
mod hopper;
mod connection;
mod game_state;
mod tick_stats;
mod schedule;
mod interact;
mod inventory;
mod lighting;
mod hostile_data;
mod hostile_mobs;
mod loot;
mod mobs;
mod nether;
mod nether_fortress;
mod nether_mobs;
mod placement;
mod portals;
mod projectiles;
mod recipes;
mod redstone;
#[rustfmt::skip]
mod recipes_data;
mod players;
mod chunkgen;
mod server;
mod sounds;
mod sea_mobs;
mod illager_mobs;
mod stronghold;
mod survival;
mod vitals;
mod structures;
mod terrain;
mod signs;
mod spawn_protection;
mod text;
mod trade_items;
mod trading;
mod world;
mod wgblocks;
mod worldgen;
#[allow(dead_code)]
mod rails;
#[allow(dead_code)]
mod vehicles;
#[allow(dead_code)]
mod vehicle_net;

pub use config::Config;
pub use server::Server;

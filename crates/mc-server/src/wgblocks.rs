//! Cached block-state lookups for world generation (by name, optional
//! properties). Names are resolved once per call site / unique argument list.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use crate::blocks;

/// Default state of the block `name` (panics on an unknown name).
pub fn state(name: &str) -> u32 {
    props(name, &[])
}

/// State of `name` with the given properties changed from the defaults.
pub fn props(name: &str, values: &[(&str, &str)]) -> u32 {
    static CACHE: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    let key = if values.is_empty() {
        name.to_owned()
    } else {
        let mut key = String::from(name);
        for (k, v) in values {
            key.push('|');
            key.push_str(k);
            key.push('=');
            key.push_str(v);
        }
        key
    };
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *found;
    }
    let block = blocks::by_name(name).unwrap_or_else(|| panic!("unknown block {name}"));
    let state = if values.is_empty() { block.default_state } else { block.state_with(values) };
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, state);
    state
}

/// `blk!("stone")` / `blk!("oak_stairs", "facing" => "east")`: memoized per call site.
#[macro_export]
macro_rules! blk {
    ($name:literal) => {{
        static S: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *S.get_or_init(|| $crate::wgblocks::state($name))
    }};
    ($name:literal, $($k:literal => $v:literal),+ $(,)?) => {{
        static S: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *S.get_or_init(|| $crate::wgblocks::props($name, &[$(($k, $v)),+]))
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn named_states_resolve() {
        assert_eq!(crate::blk!("stone"), crate::blocks::STONE);
        let lower = crate::blk!("tall_grass", "half" => "lower");
        let upper = crate::blk!("tall_grass", "half" => "upper");
        assert_ne!(lower, upper);
        let snowy = crate::blk!("grass_block", "snowy" => "true");
        assert_ne!(snowy, crate::blocks::GRASS_BLOCK);
    }
}

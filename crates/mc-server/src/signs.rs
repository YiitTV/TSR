//! Sign text: the Open Sign Editor / Update Sign packets, per-world storage
//! (`signs.bin` in each dimension folder, like `containers.bin`) and the block
//! entity NBT that carries the text to clients (Level Chunk and Block Entity
//! Data).
//!
//! Packets (protocol 774): clientbound Open Sign Editor `0x3a` (position,
//! is_front_text), serverbound Update Sign `0x3b` (position, is_front_text,
//! four strings). In 1.21.11 the sign block entity NBT is
//! `{front_text:{messages:[4 strings],color,has_glowing_text}, back_text:{..},
//! is_waxed}`; a plain text component without style is a bare NBT string.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use mc_protocol::{
    block_entities::block_entity_type,
    codec::{CodecError, PacketReader, PacketWriter},
};
use tracing::warn;

use crate::world::Dimension;

pub const SERVER_OPEN_SIGN_EDITOR_ID: i32 = 0x3a;
pub const CLIENT_UPDATE_SIGN_ID: i32 = 0x3b;
/// `minecraft:sign` block entity type id.
pub const TYPE_SIGN: u8 = 7;
/// `minecraft:hanging_sign` block entity type id.
pub const TYPE_HANGING_SIGN: u8 = 8;
/// Longest line the Update Sign packet may carry (vanilla `readUtf(384)`).
pub const MAX_LINE_CHARS: usize = 384;
/// Squared distance (blocks) within which a player may edit a sign.
pub const EDIT_REACH_SQ: f64 = 64.0;

const FILE_VERSION: u8 = 1;
const MAX_SIGNS: i32 = 1_000_000;

pub type Lines = [String; 4];
pub type Pos = (i32, i32, i32);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SignText {
    pub front: Lines,
    pub back: Lines,
}

impl SignText {
    pub fn is_blank(&self) -> bool {
        self.front.iter().chain(self.back.iter()).all(|line| line.is_empty())
    }
}

/// Whether a block state is a sign or hanging sign (standing, wall or ceiling).
pub fn is_sign_state(state: u32) -> bool {
    matches!(block_entity_type(state), Some(TYPE_SIGN | TYPE_HANGING_SIGN))
}

/// Vanilla `StringUtil.isAllowedChatCharacter`: no section sign, no control
/// characters, no DEL.
fn allowed_char(c: char) -> bool {
    c != '\u{a7}' && c >= ' ' && c != '\u{7f}'
}

/// Drops illegal characters and cuts the line to [`MAX_LINE_CHARS`].
pub fn sanitize_line(line: &str) -> String {
    line.chars().filter(|&c| allowed_char(c)).take(MAX_LINE_CHARS).collect()
}

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

/// Serverbound Update Sign (`0x3b`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateSign {
    pub pos: Pos,
    pub front: bool,
    /// Already filtered with [`sanitize_line`].
    pub lines: Lines,
}

impl UpdateSign {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let pos = reader.read_position()?;
        let front = reader.read_bool()?;
        let mut lines: Lines = Default::default();
        for line in &mut lines {
            *line = sanitize_line(&reader.read_string(MAX_LINE_CHARS)?);
        }
        reader.finish()?;
        Ok(Self { pos, front, lines })
    }
}

/// Clientbound Open Sign Editor (`0x3a`).
pub fn encode_open_sign_editor(pos: Pos, front: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_position(pos.0, pos.1, pos.2);
    writer.put_bool(front);
    writer.into_inner()
}

// ---------------------------------------------------------------------------
// Facing
// ---------------------------------------------------------------------------

fn facing_yaw(facing: &str) -> f32 {
    match facing {
        "south" => 0.0,
        "west" => 90.0,
        "north" => 180.0,
        _ => 270.0, // east
    }
}

/// Vanilla `SignBlockEntity.isFacingFrontText`: whether a player at
/// `(px, pz)` stands on the front side of the sign block at `pos`.
pub fn facing_front(state: u32, pos: Pos, px: f64, pz: f64) -> bool {
    let Some(block) = crate::blocks::by_state(state) else {
        return true;
    };
    let yaw = if block.name.ends_with("wall_hanging_sign") {
        facing_yaw(block.prop_value(state, "facing").unwrap_or("north")) + 90.0
    } else if block.name.ends_with("wall_sign") {
        facing_yaw(block.prop_value(state, "facing").unwrap_or("north"))
    } else {
        let rotation: f32 = block.prop_value(state, "rotation").and_then(|v| v.parse().ok()).unwrap_or(0.0);
        rotation * 22.5
    };
    let dx = px - (f64::from(pos.0) + 0.5);
    let dz = pz - (f64::from(pos.2) + 0.5);
    let angle = (dz.atan2(dx).to_degrees() - 90.0) as f32;
    let mut diff = (yaw - angle).rem_euclid(360.0);
    if diff > 180.0 {
        diff = 360.0 - diff;
    }
    diff <= 90.0
}

// ---------------------------------------------------------------------------
// Block entity NBT
// ---------------------------------------------------------------------------

/// Modified UTF-8 as used by NBT strings.
fn modified_utf8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            0 => out.extend_from_slice(&[0xc0, 0x80]),
            1..=0x7f => out.push(unit as u8),
            0x80..=0x7ff => {
                out.push(0xc0 | (unit >> 6) as u8);
                out.push(0x80 | (unit & 0x3f) as u8);
            }
            _ => {
                out.push(0xe0 | (unit >> 12) as u8);
                out.push(0x80 | ((unit >> 6) & 0x3f) as u8);
                out.push(0x80 | (unit & 0x3f) as u8);
            }
        }
    }
    out
}

fn put_name(w: &mut PacketWriter, tag: u8, name: &str) {
    w.put_u8(tag);
    w.put_u16(name.len() as u16);
    w.put_bytes(name.as_bytes());
}

fn put_string_payload(w: &mut PacketWriter, text: &str) {
    let bytes = modified_utf8(text);
    w.put_u16(bytes.len().min(usize::from(u16::MAX)) as u16);
    w.put_bytes(&bytes[..bytes.len().min(usize::from(u16::MAX))]);
}

fn put_side(w: &mut PacketWriter, name: &str, lines: &Lines) {
    put_name(w, 10, name);
    put_name(w, 9, "messages");
    w.put_u8(8);
    w.put_i32(4);
    for line in lines {
        put_string_payload(w, line);
    }
    put_name(w, 8, "color");
    put_string_payload(w, "black");
    put_name(w, 1, "has_glowing_text");
    w.put_u8(0);
    w.put_u8(0); // end of side
}

/// Network NBT (nameless root compound) of a sign block entity.
pub fn sign_nbt(text: &SignText) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_u8(10);
    put_side(&mut w, "front_text", &text.front);
    put_side(&mut w, "back_text", &text.back);
    put_name(&mut w, 1, "is_waxed");
    w.put_u8(0);
    w.put_u8(0); // end of root
    w.into_inner()
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

/// Sign text of one world, all three dimensions.
pub struct SignStore {
    roots: [PathBuf; 3],
    signs: Mutex<[HashMap<Pos, SignText>; 3]>,
}

fn dim_roots(root: &Path) -> [PathBuf; 3] {
    [root.to_path_buf(), root.join("DIM-1"), root.join("DIM1")]
}

impl SignStore {
    /// Opens (and loads) the sign files under a world folder.
    pub fn open(root: &Path) -> Self {
        let roots = dim_roots(root);
        let mut signs: [HashMap<Pos, SignText>; 3] = Default::default();
        for (index, dir) in roots.iter().enumerate() {
            let path = dir.join("signs.bin");
            if let Ok(bytes) = fs::read(&path) {
                match decode_signs(&bytes) {
                    Some(map) => signs[index] = map,
                    None => warn!(path = %path.display(), "ignoring unreadable sign file"),
                }
            }
        }
        Self { roots, signs: Mutex::new(signs) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, [HashMap<Pos, SignText>; 3]> {
        self.signs.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn get(&self, dim: Dimension, pos: Pos) -> Option<SignText> {
        self.lock()[usize::from(dim.id())].get(&pos).cloned()
    }

    /// Block entity NBT of the sign at `pos`, when it has any text.
    pub fn nbt_at(&self, dim: Dimension, pos: Pos) -> Option<Vec<u8>> {
        self.lock()[usize::from(dim.id())].get(&pos).map(sign_nbt)
    }

    /// Replaces one side of a sign. Returns the new full text.
    pub fn update_side(&self, dim: Dimension, pos: Pos, front: bool, lines: Lines) -> SignText {
        let index = usize::from(dim.id());
        let mut all = self.lock();
        let mut text = all[index].get(&pos).cloned().unwrap_or_default();
        if front {
            text.front = lines;
        } else {
            text.back = lines;
        }
        if text.is_blank() {
            all[index].remove(&pos);
        } else {
            all[index].insert(pos, text.clone());
        }
        self.save(&all, index);
        text
    }

    /// Forgets the text of a sign (block removed or replaced).
    pub fn remove(&self, dim: Dimension, pos: Pos) {
        let index = usize::from(dim.id());
        let mut all = self.lock();
        if all[index].remove(&pos).is_some() {
            self.save(&all, index);
        }
    }

    fn save(&self, all: &[HashMap<Pos, SignText>; 3], index: usize) {
        let path = self.roots[index].join("signs.bin");
        if all[index].is_empty() && !path.exists() {
            return;
        }
        let tmp = path.with_extension("tmp");
        let result = fs::create_dir_all(&self.roots[index])
            .and_then(|()| fs::write(&tmp, encode_signs(&all[index])))
            .and_then(|()| fs::rename(&tmp, &path));
        if let Err(error) = result {
            warn!(%error, "could not save sign text");
        }
    }
}

fn encode_signs(map: &HashMap<Pos, SignText>) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_u8(FILE_VERSION);
    w.put_varint(map.len() as i32);
    let mut positions: Vec<_> = map.keys().copied().collect();
    positions.sort_unstable();
    for pos in positions {
        w.put_i32(pos.0);
        w.put_i32(pos.1);
        w.put_i32(pos.2);
        let text = &map[&pos];
        for line in text.front.iter().chain(text.back.iter()) {
            let _ = w.put_string(line, MAX_LINE_CHARS);
        }
    }
    w.into_inner()
}

fn decode_signs(bytes: &[u8]) -> Option<HashMap<Pos, SignText>> {
    let mut r = PacketReader::new(bytes);
    if r.read_u8().ok()? != FILE_VERSION {
        return None;
    }
    let count = r.read_varint().ok()?;
    if !(0..=MAX_SIGNS).contains(&count) {
        return None;
    }
    let mut map = HashMap::new();
    for _ in 0..count {
        let pos = (r.read_i32().ok()?, r.read_i32().ok()?, r.read_i32().ok()?);
        let mut text = SignText::default();
        for line in text.front.iter_mut().chain(text.back.iter_mut()) {
            *line = sanitize_line(&r.read_string(MAX_LINE_CHARS).ok()?);
        }
        map.insert(pos, text);
    }
    r.finish().ok()?;
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(a: &str, b: &str, c: &str, d: &str) -> Lines {
        [a.into(), b.into(), c.into(), d.into()]
    }

    fn update_payload(pos: Pos, front: bool, text: [&str; 4]) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.put_position(pos.0, pos.1, pos.2);
        w.put_bool(front);
        for line in text {
            w.put_string(line, 1000).unwrap();
        }
        w.into_inner()
    }

    #[test]
    fn update_sign_decodes_and_filters_illegal_characters() {
        let payload = update_payload((1, 64, -2), false, ["hello", "\u{a7}ared\u{7}", "tab\there\u{7f}", ""]);
        let update = UpdateSign::decode(&payload).unwrap();
        assert_eq!(update.pos, (1, 64, -2));
        assert!(!update.front);
        assert_eq!(update.lines, lines("hello", "ared", "tabhere", ""));
    }

    #[test]
    fn update_sign_rejects_overlong_lines_and_trailing_bytes() {
        let long = "x".repeat(MAX_LINE_CHARS + 1);
        assert!(UpdateSign::decode(&update_payload((0, 0, 0), true, [&long, "", "", ""])).is_err());
        let mut payload = update_payload((0, 0, 0), true, ["a", "", "", ""]);
        payload.push(0);
        assert!(UpdateSign::decode(&payload).is_err());
        assert_eq!(sanitize_line(&"y".repeat(1000)).chars().count(), MAX_LINE_CHARS);
    }

    #[test]
    fn open_editor_packet_bytes() {
        let mut w = PacketWriter::new();
        w.put_position(3, 70, -4);
        let mut expected = w.into_inner();
        expected.push(1);
        assert_eq!(encode_open_sign_editor((3, 70, -4), true), expected);
        assert_eq!(*encode_open_sign_editor((3, 70, -4), false).last().unwrap(), 0);
    }

    #[test]
    fn sign_nbt_bytes() {
        let text = SignText { front: lines("Hi", "", "", ""), back: Default::default() };
        let nbt = sign_nbt(&text);
        let mut expected: Vec<u8> = vec![10];
        // front_text compound
        expected.extend_from_slice(&[10, 0, 10]);
        expected.extend_from_slice(b"front_text");
        expected.extend_from_slice(&[9, 0, 8]);
        expected.extend_from_slice(b"messages");
        expected.extend_from_slice(&[8, 0, 0, 0, 4]);
        expected.extend_from_slice(&[0, 2, b'H', b'i']);
        expected.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        expected.extend_from_slice(&[8, 0, 5]);
        expected.extend_from_slice(b"color");
        expected.extend_from_slice(&[0, 5]);
        expected.extend_from_slice(b"black");
        expected.extend_from_slice(&[1, 0, 16]);
        expected.extend_from_slice(b"has_glowing_text");
        expected.extend_from_slice(&[0, 0]);
        assert_eq!(&nbt[..expected.len()], &expected[..]);
        // back_text follows, then is_waxed = 0 and the root end.
        assert!(nbt.windows(9).any(|w| w == b"back_text"));
        assert!(nbt.ends_with(&[1, 0, 8, b'i', b's', b'_', b'w', b'a', b'x', b'e', b'd', 0, 0]));
    }

    #[test]
    fn modified_utf8_encodes_nul_and_non_ascii() {
        assert_eq!(modified_utf8("a\0"), vec![b'a', 0xc0, 0x80]);
        assert_eq!(modified_utf8("\u{e9}"), vec![0xc3, 0xa9]);
        assert_eq!(modified_utf8("\u{20ac}"), vec![0xe2, 0x82, 0xac]);
        assert_eq!(modified_utf8("\u{1f600}"), vec![0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]);
    }

    #[test]
    fn store_persists_and_forgets_text() {
        let dir = std::env::temp_dir().join(format!("rustmc-signs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let store = SignStore::open(&dir);
        assert!(store.nbt_at(Dimension::Overworld, (1, 2, 3)).is_none());
        store.update_side(Dimension::Overworld, (1, 2, 3), true, lines("a", "b", "c", "d"));
        let both = store.update_side(Dimension::Overworld, (1, 2, 3), false, lines("e", "", "", ""));
        assert_eq!(both.front[0], "a");
        assert_eq!(both.back[0], "e");
        store.update_side(Dimension::Nether, (9, 9, 9), true, lines("n", "", "", ""));
        let reopened = SignStore::open(&dir);
        assert_eq!(reopened.get(Dimension::Overworld, (1, 2, 3)), Some(both));
        assert!(reopened.get(Dimension::Overworld, (9, 9, 9)).is_none());
        assert_eq!(reopened.get(Dimension::Nether, (9, 9, 9)).unwrap().front[0], "n");
        reopened.remove(Dimension::Overworld, (1, 2, 3));
        assert!(SignStore::open(&dir).get(Dimension::Overworld, (1, 2, 3)).is_none());
        // Blank text is not stored.
        reopened.update_side(Dimension::Nether, (9, 9, 9), true, Default::default());
        assert!(reopened.get(Dimension::Nether, (9, 9, 9)).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_states_and_facing() {
        let oak = crate::blocks::by_name("oak_sign").unwrap();
        assert!(is_sign_state(oak.default_state));
        assert!(is_sign_state(crate::blocks::by_name("oak_wall_sign").unwrap().default_state));
        assert!(is_sign_state(crate::blocks::by_name("oak_hanging_sign").unwrap().default_state));
        assert!(!is_sign_state(crate::blocks::by_name("stone").unwrap().default_state));
        // rotation 0 faces south (+z): a player to the south sees the front.
        let south = oak.state_with(&[("rotation", "0")]);
        assert!(facing_front(south, (0, 64, 0), 0.5, 5.5));
        assert!(!facing_front(south, (0, 64, 0), 0.5, -4.5));
        let wall = crate::blocks::by_name("oak_wall_sign").unwrap();
        let north_wall = wall.state_with(&[("facing", "north")]);
        assert!(facing_front(north_wall, (0, 64, 0), 0.5, -4.5));
        assert!(!facing_front(north_wall, (0, 64, 0), 0.5, 5.5));
    }
}

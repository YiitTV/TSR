#![allow(dead_code)] // public API shared with chat and upcoming commands modules

//! Network-format NBT text component builder for Minecraft 1.21.11 (protocol 774).
//!
//! Produces anonymous NBT (`TAG_Compound` root without a root name) suitable for
//! System Chat, Disconnect, Server Data, Tab List Header/Footer, and Combat Death
//! packets.

const TAG_END: u8 = 0;
const TAG_BYTE: u8 = 1;
const TAG_STRING: u8 = 8;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;

/// Named vanilla chat colors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Color {
    Black,
    DarkBlue,
    DarkGreen,
    DarkAqua,
    DarkRed,
    DarkPurple,
    Gold,
    Gray,
    DarkGray,
    Blue,
    Green,
    Aqua,
    Red,
    LightPurple,
    Yellow,
    White,
}

impl Color {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::DarkBlue => "dark_blue",
            Self::DarkGreen => "dark_green",
            Self::DarkAqua => "dark_aqua",
            Self::DarkRed => "dark_red",
            Self::DarkPurple => "dark_purple",
            Self::Gold => "gold",
            Self::Gray => "gray",
            Self::DarkGray => "dark_gray",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Aqua => "aqua",
            Self::Red => "red",
            Self::LightPurple => "light_purple",
            Self::Yellow => "yellow",
            Self::White => "white",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Content {
    Text(String),
    Translate { key: String, with: Vec<Text> },
}

/// A Minecraft text component that serializes to network NBT.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Text {
    content: Content,
    color: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    extra: Vec<Text>,
}

impl Text {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            content: Content::Text(text.into()),
            color: None,
            bold: None,
            italic: None,
            extra: Vec::new(),
        }
    }

    pub fn translate(key: impl Into<String>, with: impl Into<Vec<Text>>) -> Self {
        Self {
            content: Content::Translate {
                key: key.into(),
                with: with.into(),
            },
            color: None,
            bold: None,
            italic: None,
            extra: Vec::new(),
        }
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color.as_str().to_owned());
        self
    }

    pub fn color_str(mut self, color: impl Into<String>) -> Self {
        self.color = Some(color.into());
        self
    }

    pub fn bold(mut self, bold: bool) -> Self {
        self.bold = Some(bold);
        self
    }

    pub fn italic(mut self, italic: bool) -> Self {
        self.italic = Some(italic);
        self
    }

    pub fn extra(mut self, child: Text) -> Self {
        self.extra.push(child);
        self
    }

    pub fn with_extra(mut self, children: impl IntoIterator<Item = Text>) -> Self {
        self.extra.extend(children);
        self
    }

    /// Encodes this component as network NBT (anonymous `TAG_Compound`).
    pub fn to_nbt(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(TAG_COMPOUND);
        self.write_compound_body(&mut out);
        out
    }

    fn write_compound_body(&self, out: &mut Vec<u8>) {
        match &self.content {
            Content::Text(text) => write_named_string(out, "text", text),
            Content::Translate { key, with } => {
                write_named_string(out, "translate", key);
                if !with.is_empty() {
                    write_named_component_list(out, "with", with);
                }
            }
        }
        if let Some(color) = &self.color {
            write_named_string(out, "color", color);
        }
        if let Some(bold) = self.bold {
            write_named_bool(out, "bold", bold);
        }
        if let Some(italic) = self.italic {
            write_named_bool(out, "italic", italic);
        }
        if !self.extra.is_empty() {
            write_named_component_list(out, "extra", &self.extra);
        }
        out.push(TAG_END);
    }
}

fn write_named_string(out: &mut Vec<u8>, name: &str, value: &str) {
    out.push(TAG_STRING);
    write_nbt_string(out, name);
    write_nbt_string(out, value);
}

fn write_named_bool(out: &mut Vec<u8>, name: &str, value: bool) {
    out.push(TAG_BYTE);
    write_nbt_string(out, name);
    out.push(u8::from(value));
}

fn write_named_component_list(out: &mut Vec<u8>, name: &str, items: &[Text]) {
    out.push(TAG_LIST);
    write_nbt_string(out, name);
    out.push(TAG_COMPOUND);
    out.extend_from_slice(&(items.len() as i32).to_be_bytes());
    for item in items {
        item.write_compound_body(out);
    }
}

/// Writes an NBT string (`u16` length prefix + Java Modified UTF-8).
fn write_nbt_string(out: &mut Vec<u8>, text: &str) {
    let encoded = modified_utf8(text);
    let len = encoded.len().min(u16::MAX as usize);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(&encoded[..len]);
}

fn modified_utf8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            0x0001..=0x007f => out.push(unit as u8),
            0x0000 | 0x0080..=0x07ff => {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_nbt_bytes() {
        let bytes = Text::plain("hi").to_nbt();
        let expected = vec![
            TAG_COMPOUND,
            TAG_STRING,
            0,
            4,
            b't',
            b'e',
            b'x',
            b't',
            0,
            2,
            b'h',
            b'i',
            TAG_END,
        ];
        assert_eq!(bytes, expected);
    }

    #[test]
    fn styled_text_nbt_bytes() {
        let bytes = Text::plain("yo")
            .color(Color::Yellow)
            .bold(true)
            .italic(false)
            .to_nbt();
        let mut expected = vec![TAG_COMPOUND];
        // text = "yo"
        expected.extend_from_slice(&[TAG_STRING, 0, 4]);
        expected.extend_from_slice(b"text");
        expected.extend_from_slice(&[0, 2]);
        expected.extend_from_slice(b"yo");
        // color = "yellow"
        expected.extend_from_slice(&[TAG_STRING, 0, 5]);
        expected.extend_from_slice(b"color");
        expected.extend_from_slice(&[0, 6]);
        expected.extend_from_slice(b"yellow");
        // bold = 1
        expected.extend_from_slice(&[TAG_BYTE, 0, 4]);
        expected.extend_from_slice(b"bold");
        expected.push(1);
        // italic = 0
        expected.extend_from_slice(&[TAG_BYTE, 0, 6]);
        expected.extend_from_slice(b"italic");
        expected.push(0);
        expected.push(TAG_END);
        assert_eq!(bytes, expected);
    }

    #[test]
    fn translate_with_and_extra_nbt_bytes() {
        let bytes = Text::translate("multiplayer.player.joined", vec![Text::plain("Alice")])
            .color(Color::Yellow)
            .extra(Text::plain("!").bold(true))
            .to_nbt();

        let mut expected = vec![TAG_COMPOUND];
        // translate
        expected.extend_from_slice(&[TAG_STRING, 0, 9]);
        expected.extend_from_slice(b"translate");
        expected.extend_from_slice(&[0, 25]);
        expected.extend_from_slice(b"multiplayer.player.joined");
        // with: [ { text: "Alice" } ]
        expected.extend_from_slice(&[TAG_LIST, 0, 4]);
        expected.extend_from_slice(b"with");
        expected.push(TAG_COMPOUND);
        expected.extend_from_slice(&1_i32.to_be_bytes());
        expected.extend_from_slice(&[TAG_STRING, 0, 4]);
        expected.extend_from_slice(b"text");
        expected.extend_from_slice(&[0, 5]);
        expected.extend_from_slice(b"Alice");
        expected.push(TAG_END);
        // color = "yellow"
        expected.extend_from_slice(&[TAG_STRING, 0, 5]);
        expected.extend_from_slice(b"color");
        expected.extend_from_slice(&[0, 6]);
        expected.extend_from_slice(b"yellow");
        // extra: [ { text: "!", bold: 1 } ]
        expected.extend_from_slice(&[TAG_LIST, 0, 5]);
        expected.extend_from_slice(b"extra");
        expected.push(TAG_COMPOUND);
        expected.extend_from_slice(&1_i32.to_be_bytes());
        expected.extend_from_slice(&[TAG_STRING, 0, 4]);
        expected.extend_from_slice(b"text");
        expected.extend_from_slice(&[0, 1, b'!']);
        expected.extend_from_slice(&[TAG_BYTE, 0, 4]);
        expected.extend_from_slice(b"bold");
        expected.push(1);
        expected.push(TAG_END);
        expected.push(TAG_END);

        assert_eq!(bytes, expected);
    }

    #[test]
    fn modified_utf8_handles_nul_and_surrogate_pairs() {
        assert_eq!(modified_utf8("\0"), vec![0xc0, 0x80]);
        // U+1F600 (😀) encodes as UTF-16 surrogate pair 0xD83D 0xDE00 -> 6 bytes in Modified UTF-8
        assert_eq!(
            modified_utf8("😀"),
            vec![0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]
        );
    }
}

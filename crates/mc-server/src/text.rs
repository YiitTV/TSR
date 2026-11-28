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
    underlined: Option<bool>,
    strikethrough: Option<bool>,
    obfuscated: Option<bool>,
    extra: Vec<Text>,
}

impl Text {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            content: Content::Text(text.into()),
            color: None,
            bold: None,
            italic: None,
            underlined: None,
            strikethrough: None,
            obfuscated: None,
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
            underlined: None,
            strikethrough: None,
            obfuscated: None,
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

    pub fn underlined(mut self, underlined: bool) -> Self {
        self.underlined = Some(underlined);
        self
    }

    pub fn strikethrough(mut self, strikethrough: bool) -> Self {
        self.strikethrough = Some(strikethrough);
        self
    }

    pub fn obfuscated(mut self, obfuscated: bool) -> Self {
        self.obfuscated = Some(obfuscated);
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

    /// Parses a Minecraft JSON text component (`"hi"`, `{"text":"hi","color":"gold"}`,
    /// `[{"text":"a"},{"text":"b"}]`, etc.) into a [`Text`] ready for `to_nbt()`.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(raw.trim()).map_err(|e| format!("Invalid JSON text: {e}"))?;
        Self::from_json_value(&value, 0)
    }

    fn from_json_value(value: &serde_json::Value, depth: usize) -> Result<Self, String> {
        if depth > 32 {
            return Err("Text component nesting is too deep".into());
        }
        match value {
            serde_json::Value::String(s) => Ok(Self::plain(s)),
            serde_json::Value::Bool(b) => Ok(Self::plain(b.to_string())),
            serde_json::Value::Number(n) => Ok(Self::plain(n.to_string())),
            serde_json::Value::Array(items) => {
                if items.is_empty() {
                    return Err("Empty text component array".into());
                }
                let mut first = Self::from_json_value(&items[0], depth + 1)?;
                for item in &items[1..] {
                    first.extra.push(Self::from_json_value(item, depth + 1)?);
                }
                Ok(first)
            }
            serde_json::Value::Object(map) => {
                let mut component = if let Some(text_val) = map.get("text") {
                    let s = match text_val {
                        serde_json::Value::String(s) => s.clone(),
                        serde_json::Value::Bool(b) => b.to_string(),
                        serde_json::Value::Number(n) => n.to_string(),
                        _ => return Err("'text' field must be a string or primitive".into()),
                    };
                    Self::plain(s)
                } else if let Some(key_val) = map.get("translate") {
                    let key = key_val
                        .as_str()
                        .ok_or_else(|| "'translate' field must be a string".to_owned())?;
                    let mut with = Vec::new();
                    if let Some(with_val) = map.get("with") {
                        let arr = with_val
                            .as_array()
                            .ok_or_else(|| "'with' field must be an array".to_owned())?;
                        for item in arr {
                            with.push(Self::from_json_value(item, depth + 1)?);
                        }
                    }
                    Self::translate(key, with)
                } else if map.contains_key("extra") {
                    Self::plain("")
                } else {
                    return Err("Text component object must contain 'text' or 'translate'".into());
                };

                if let Some(c) = map.get("color") {
                    let cs = c
                        .as_str()
                        .ok_or_else(|| "'color' field must be a string".to_owned())?;
                    component.color = Some(cs.to_owned());
                }
                for (field, target) in [
                    ("bold", &mut component.bold),
                    ("italic", &mut component.italic),
                    ("underlined", &mut component.underlined),
                    ("strikethrough", &mut component.strikethrough),
                    ("obfuscated", &mut component.obfuscated),
                ] {
                    if let Some(val) = map.get(field) {
                        let b = val
                            .as_bool()
                            .ok_or_else(|| format!("'{field}' field must be a boolean"))?;
                        *target = Some(b);
                    }
                }
                if let Some(extra_val) = map.get("extra") {
                    let arr = extra_val
                        .as_array()
                        .ok_or_else(|| "'extra' field must be an array".to_owned())?;
                    for item in arr {
                        component
                            .extra
                            .push(Self::from_json_value(item, depth + 1)?);
                    }
                }
                Ok(component)
            }
            serde_json::Value::Null => Err("Text component cannot be null".into()),
        }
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
        if let Some(underlined) = self.underlined {
            write_named_bool(out, "underlined", underlined);
        }
        if let Some(strikethrough) = self.strikethrough {
            write_named_bool(out, "strikethrough", strikethrough);
        }
        if let Some(obfuscated) = self.obfuscated {
            write_named_bool(out, "obfuscated", obfuscated);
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

    #[test]
    fn parses_json_text_components_to_nbt() {
        assert_eq!(Text::from_json("\"hello\"").unwrap(), Text::plain("hello"));
        let rich = Text::from_json(
            r##"{"text":"Hi ","color":"#ffaa00","bold":true,"underlined":true,"extra":[{"text":"there","italic":true}]}"##,
        )
        .unwrap();
        assert_eq!(
            rich,
            Text::plain("Hi ")
                .color_str("#ffaa00")
                .bold(true)
                .underlined(true)
                .extra(Text::plain("there").italic(true))
        );
        let nbt = rich.to_nbt();
        assert_eq!(nbt[0], TAG_COMPOUND);
        assert!(nbt.windows(b"underlined".len()).any(|w| w == b"underlined"));

        let arr = Text::from_json(r#"["a",{"translate":"k","with":["b"]}]"#).unwrap();
        assert_eq!(
            arr,
            Text::plain("a").extra(Text::translate("k", vec![Text::plain("b")]))
        );

        assert!(Text::from_json("not json").is_err());
        assert!(Text::from_json("[]").is_err());
        assert!(Text::from_json("{}").is_err());
    }
}

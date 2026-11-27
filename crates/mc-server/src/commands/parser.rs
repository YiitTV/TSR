//! Command line tokenizer and typed argument parsers (quoted strings,
//! relative `~` coordinates, time/duration literals).

use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Token {
    pub value: String,
    /// Byte offset in the original input string where this token started.
    pub start: usize,
    /// Byte offset in the original input string where this token ended.
    pub end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ParseError {
    #[error("Unclosed quoted string")]
    UnclosedQuote,
    #[error("Invalid escape sequence '\\{0}' in quoted string")]
    InvalidEscape(char),
    #[error("Expected whitespace to end one argument, but found trailing data")]
    ExpectedWhitespace,
    #[error("Invalid number '{0}'")]
    InvalidNumber(String),
    #[error("Invalid integer '{0}'")]
    InvalidInteger(String),
    #[error("Invalid coordinate '{0}'")]
    InvalidCoordinate(String),
    #[error("Invalid duration '{0}'")]
    InvalidDuration(String),
    #[error("Relative coordinates (~) require a player position")]
    RelativeRequiresPosition,
}

/// Splits a command string into tokens, handling double-quoted strings with
/// `\"` and `\\` escapes. Preserves byte offsets so greedy remainder arguments
/// can slice directly from the original input.
pub fn tokenize(input: &str) -> Result<Vec<Token>, ParseError> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        if bytes[i] == b'"' {
            i += 1;
            let mut value = String::new();
            let mut closed = false;
            while i < len {
                let ch = input[i..].chars().next().unwrap();
                i += ch.len_utf8();
                match ch {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => {
                        let Some(next) = input[i..].chars().next() else {
                            return Err(ParseError::UnclosedQuote);
                        };
                        i += next.len_utf8();
                        match next {
                            '"' | '\\' => value.push(next),
                            other => return Err(ParseError::InvalidEscape(other)),
                        }
                    }
                    other => value.push(other),
                }
            }
            if !closed {
                return Err(ParseError::UnclosedQuote);
            }
            if i < len && !bytes[i].is_ascii_whitespace() {
                return Err(ParseError::ExpectedWhitespace);
            }
            tokens.push(Token {
                value,
                start,
                end: i,
            });
        } else {
            while i < len && !bytes[i].is_ascii_whitespace() {
                let ch = input[i..].chars().next().unwrap();
                i += ch.len_utf8();
            }
            tokens.push(Token {
                value: input[start..i].to_owned(),
                start,
                end: i,
            });
        }
    }
    Ok(tokens)
}

/// Returns the raw substring of `input` starting at `tokens[index].start`,
/// trimmed of trailing whitespace. Used for greedy `<message>` / `[reason]` args.
pub fn remainder<'a>(input: &'a str, tokens: &[Token], index: usize) -> Option<&'a str> {
    let tok = tokens.get(index)?;
    let slice = input[tok.start..].trim_end();
    (!slice.is_empty()).then_some(slice)
}

/// Parses an absolute (`12.5`) or relative (`~`, `~5`, `~-2.5`) coordinate.
pub fn parse_coord(token: &str, origin: Option<f64>) -> Result<f64, ParseError> {
    if let Some(rest) = token.strip_prefix('~') {
        let base = origin.ok_or(ParseError::RelativeRequiresPosition)?;
        if rest.is_empty() {
            return Ok(base);
        }
        let offset: f64 = rest
            .parse()
            .map_err(|_| ParseError::InvalidCoordinate(token.to_owned()))?;
        if !offset.is_finite() {
            return Err(ParseError::InvalidCoordinate(token.to_owned()));
        }
        Ok(base + offset)
    } else {
        let value: f64 = token
            .parse()
            .map_err(|_| ParseError::InvalidCoordinate(token.to_owned()))?;
        if !value.is_finite() {
            return Err(ParseError::InvalidCoordinate(token.to_owned()));
        }
        Ok(value)
    }
}

/// Parses an absolute or relative rotation angle (`yaw` or `pitch`).
pub fn parse_angle(token: &str, origin: Option<f32>) -> Result<f32, ParseError> {
    let val = parse_coord(token, origin.map(f64::from))?;
    Ok(val as f32)
}

/// Parses a signed integer argument.
pub fn parse_i32(token: &str) -> Result<i32, ParseError> {
    token
        .parse::<i32>()
        .map_err(|_| ParseError::InvalidInteger(token.to_owned()))
}

/// Parses a Minecraft time value (`1000`, `100t`, `30s`, `2d`).
pub fn parse_time_ticks(token: &str) -> Result<i64, ParseError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(ParseError::InvalidNumber(token.to_owned()));
    }
    let (num_str, multiplier) = if let Some(s) = trimmed.strip_suffix('d') {
        (s, 24_000.0_f64)
    } else if let Some(s) = trimmed.strip_suffix('s') {
        (s, 20.0_f64)
    } else if let Some(s) = trimmed.strip_suffix('t') {
        (s, 1.0_f64)
    } else {
        (trimmed, 1.0_f64)
    };
    let val: f64 = num_str
        .parse()
        .map_err(|_| ParseError::InvalidNumber(token.to_owned()))?;
    if !val.is_finite() {
        return Err(ParseError::InvalidNumber(token.to_owned()));
    }
    Ok((val * multiplier).round() as i64)
}

/// Parses a `/weather` duration argument. Plain numbers are seconds (`* 20` ticks),
/// while `t` = ticks, `s` = seconds, `d` = days.
pub fn parse_weather_duration_ticks(token: &str) -> Result<u32, ParseError> {
    let trimmed = token.trim();
    let (num_str, multiplier) = if let Some(s) = trimmed.strip_suffix('d') {
        (s, 24_000.0_f64)
    } else if let Some(s) = trimmed.strip_suffix('t') {
        (s, 1.0_f64)
    } else if let Some(s) = trimmed.strip_suffix('s') {
        (s, 20.0_f64)
    } else {
        // Vanilla `/weather rain 60` means 60 seconds.
        (trimmed, 20.0_f64)
    };
    let val: f64 = num_str
        .parse()
        .map_err(|_| ParseError::InvalidDuration(token.to_owned()))?;
    if !val.is_finite() || val < 0.0 {
        return Err(ParseError::InvalidDuration(token.to_owned()));
    }
    let ticks = (val * multiplier).round();
    if ticks < 1.0 || ticks > u32::MAX as f64 {
        return Err(ParseError::InvalidDuration(token.to_owned()));
    }
    Ok(ticks as u32)
}

/// Checks if a string looks like a coordinate (`~...` or parseable `f64`).
pub fn looks_like_coord(token: &str) -> bool {
    token.starts_with('~') || token.parse::<f64>().is_ok()
}

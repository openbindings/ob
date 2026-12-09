//! RFC 8785 §§3.2.2–3.2.4 and OpenBindings Appendix A. The digest input
//! is the UTF-8 JCS value alone, including neither a BOM nor a final LF.
use super::{Error, Result};
use crate::{obi::Loaded, text};
use openbindings::{JsonKind, JsonRef, JsonValue};

/// Why one value cannot be carried exactly.
type Reason = &'static str;

/// The refusal for one value names where it is, so a large document can be
/// fixed; a number that must keep its digits can be written as a string.
fn refused_at(reason: &str, value: JsonRef<'_>, source: &Loaded) -> Error {
    let at = value.location();
    let pointer = at.pointer.as_ref().map_or_else(|| "/".to_owned(), text::at);
    let mut message = format!(
        "RFC 8785 cannot carry this document exactly: {reason}\n  {}:{}:{} (at {pointer})",
        source.name,
        at.line,
        text::column(&source.text, &at)
    );
    if value.kind() == JsonKind::Number {
        message.push_str("\nhint: write a number that must keep every digit as a string");
    } else if value.kind() == JsonKind::String {
        message.push_str("\nhint: replace the invalid character or escape with a Unicode character allowed by RFC 8785");
    }
    Error::refused(message)
}
fn string(value: JsonRef<'_>) -> std::result::Result<String, Reason> {
    let s = value
        .as_str()
        .ok_or("a string contains an unpaired surrogate")?;
    if s.chars().any(|c| {
        let cp = u32::from(c);
        (0xfdd0..=0xfdef).contains(&cp) || cp & 0xffff >= 0xfffe
    }) {
        return Err("a string contains a Unicode noncharacter");
    }
    serde_json::to_string(s).map_err(|_| "cannot serialize a string")
}

/// serde_json supplies shortest round-trippable binary64 digits. Place the
/// decimal point and exponent as ECMAScript Number::toString specifies.
fn number(v: JsonRef<'_>) -> std::result::Result<String, Reason> {
    let f: f64 = v
        .text()
        .parse()
        .map_err(|_| "a number is outside binary64")?;
    if !f.is_finite() {
        return Err("a number is outside binary64");
    }
    let mut rendered = String::new();
    if f == 0.0 {
        rendered.push('0');
    } else {
        if f < 0.0 {
            rendered.push('-');
        }
        let shortest = serde_json::to_string(&f.abs()).map_err(|_| "cannot serialize a number")?;
        let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
        let shift: i32 = exponent.parse().map_err(|_| "cannot serialize a number")?;
        let point = mantissa.find('.').unwrap_or(mantissa.len()) as i32;
        let digits = mantissa.replace('.', "");
        let trimmed = digits.trim_start_matches('0');
        let n = point + shift - (digits.len() - trimmed.len()) as i32;
        let digits = trimmed.trim_end_matches('0');
        if !(-5..=21).contains(&n) {
            rendered.push_str(&digits[..1]);
            if digits.len() > 1 {
                rendered.push('.');
                rendered.push_str(&digits[1..]);
            }
            rendered.push_str(&format!("e{:+}", n - 1));
        } else if n <= 0 {
            rendered.push_str("0.");
            rendered.extend(std::iter::repeat_n('0', (-n) as usize));
            rendered.push_str(digits);
        } else if n as usize >= digits.len() {
            rendered.push_str(digits);
            rendered.extend(std::iter::repeat_n('0', n as usize - digits.len()));
        } else {
            rendered.push_str(&digits[..n as usize]);
            rendered.push('.');
            rendered.push_str(&digits[n as usize..]);
        }
    }
    let exact = JsonValue::parse(&rendered).map_err(|_| "cannot serialize a number")?;
    if exact.semantic_eq(&v.to_owned()) != Some(true) {
        return Err("binary64 rendering would change a number's exact decimal value");
    }
    Ok(rendered)
}

enum Token<'a> {
    Value(JsonRef<'a>),
    Punct(char),
}
pub(super) fn render(root: &JsonValue, source: &Loaded) -> Result<String> {
    let mut stack = vec![Token::Value(root.view())];
    let mut out = String::new();
    while let Some(token) = stack.pop() {
        let v = match token {
            Token::Punct(ch) => {
                out.push(ch);
                continue;
            }
            Token::Value(v) => v,
        };
        match v.kind() {
            JsonKind::Null | JsonKind::Boolean => out.push_str(v.text()),
            JsonKind::String => out.push_str(&string(v).map_err(|r| refused_at(r, v, source))?),
            JsonKind::Number => out.push_str(&number(v).map_err(|r| refused_at(r, v, source))?),
            JsonKind::Array => {
                out.push('[');
                stack.push(Token::Punct(']'));
                let items: Vec<_> = v.elements().into_iter().flatten().collect();
                for (i, item) in items.into_iter().enumerate().rev() {
                    stack.push(Token::Value(item));
                    if i > 0 {
                        stack.push(Token::Punct(','));
                    }
                }
            }
            JsonKind::Object => {
                out.push('{');
                stack.push(Token::Punct('}'));
                let mut members: Vec<_> = v.members().into_iter().flatten().collect();
                members.sort_unstable_by(|a, b| {
                    a.name
                        .as_string()
                        .expect("member name")
                        .utf16_units()
                        .cmp(b.name.as_string().expect("member name").utf16_units())
                });
                if let Some(pair) = members.windows(2).find(|p| {
                    p[0].name.as_string().unwrap().utf16_units().eq(p[1]
                        .name
                        .as_string()
                        .unwrap()
                        .utf16_units())
                }) {
                    return Err(refused_at(
                        &format!(
                            "an object repeats a member name {}. Keep one member with that name",
                            pair[1].name.text()
                        ),
                        v,
                        source,
                    ));
                }
                for (i, m) in members.into_iter().enumerate().rev() {
                    stack.push(Token::Value(m.value));
                    stack.push(Token::Punct(':'));
                    stack.push(Token::Value(m.name));
                    if i > 0 {
                        stack.push(Token::Punct(','));
                    }
                }
            }
        }
    }
    Ok(out)
}

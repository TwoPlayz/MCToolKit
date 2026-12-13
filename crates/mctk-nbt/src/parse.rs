//! Reading stringified NBT (SNBT) back.

use crate::{Compound, Error, List, MAX_DEPTH, Tag, TagType};

/// Reads SNBT entries, one after another (separated by new lines or commas), each a `value` or a
/// `name: value`. A single word that is neither quoted, a number nor named is refused, so that
/// ordinary text is not taken for a tag.
pub fn parse_snbt(text: &str) -> Result<Vec<(Option<String>, Tag)>, Error> {
    let mut p = Parser { text, at: 0 };
    let mut out = Vec::new();
    loop {
        p.skip(true);
        if p.peek().is_none() {
            return Ok(out);
        }
        let start = p.at;
        let named = match p.peek() {
            Some('{' | '[') => None,
            _ => {
                let key = p.key()?;
                p.skip(false);
                if p.eat(':') {
                    Some(key)
                } else {
                    p.at = start;
                    None
                }
            }
        };
        p.skip(false);
        let bare = named.is_none() && !matches!(p.peek(), Some('{' | '[' | '"' | '\''));
        let tag = p.value(0)?;
        if bare && matches!(tag, Tag::String(_)) {
            return Err(p.error("not a tag"));
        }
        out.push((named, tag));
        p.skip(false);
        if !matches!(p.peek(), None | Some(',' | '\n' | '\r')) {
            return Err(p.error("text after a tag"));
        }
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

fn is_bare(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-.+".contains(c)
}

impl Parser<'_> {
    fn error(&self, what: &str) -> Error {
        Error::BadString(format!("{what} at character {}", self.at))
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.at += c.len_utf8();
        }
        found
    }

    fn skip(&mut self, commas: bool) {
        while self.peek().is_some_and(|c| c == ' ' || c == '\t' || (commas && matches!(c, '\n' | '\r' | ','))) {
            self.next();
        }
    }

    /// Spaces and new lines, inside brackets.
    fn space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.next();
        }
    }

    fn word(&mut self) -> String {
        let start = self.at;
        while self.peek().is_some_and(is_bare) {
            self.next();
        }
        self.text[start..self.at].to_string()
    }

    fn quoted(&mut self) -> Result<String, Error> {
        let quote = self.next().ok_or_else(|| self.error("no string"))?;
        let mut out = String::new();
        loop {
            match self.next().ok_or_else(|| self.error("unclosed string"))? {
                c if c == quote => return Ok(out),
                '\\' => match self.next().ok_or_else(|| self.error("unclosed string"))? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'u' => {
                        let code = self.text.get(self.at..self.at + 4).and_then(|h| u32::from_str_radix(h, 16).ok());
                        out.push(code.and_then(char::from_u32).ok_or_else(|| self.error("bad \\u escape"))?);
                        self.at += 4;
                    }
                    c => out.push(c),
                },
                c => out.push(c),
            }
        }
    }

    fn key(&mut self) -> Result<String, Error> {
        match self.peek() {
            Some('"' | '\'') => self.quoted(),
            _ => {
                let w = self.word();
                if w.is_empty() { Err(self.error("expected a name or value")) } else { Ok(w) }
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Tag, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::TooDeep(MAX_DEPTH));
        }
        match self.peek() {
            Some('{') => {
                self.next();
                let mut map = Compound::new();
                loop {
                    self.space();
                    if self.eat('}') {
                        return Ok(Tag::Compound(map));
                    }
                    let key = self.key()?;
                    self.space();
                    if !self.eat(':') {
                        return Err(self.error("expected ':'"));
                    }
                    self.space();
                    map.insert(key, self.value(depth + 1)?);
                    self.space();
                    if !self.eat(',') && self.peek() != Some('}') {
                        return Err(self.error("expected ',' or '}'"));
                    }
                }
            }
            Some('[') => {
                self.next();
                let array = match self.text.get(self.at..self.at + 2) {
                    Some("B;") => Some(TagType::ByteArray),
                    Some("I;") => Some(TagType::IntArray),
                    Some("L;") => Some(TagType::LongArray),
                    _ => None,
                };
                if array.is_some() {
                    self.at += 2;
                }
                let mut items = Vec::new();
                loop {
                    self.space();
                    if self.eat(']') {
                        break;
                    }
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if !self.eat(',') && self.peek() != Some(']') {
                        return Err(self.error("expected ',' or ']'"));
                    }
                }
                let numbers = |max: i64| {
                    items
                        .iter()
                        .map(|t| t.as_i64().filter(|v| (-max - 1..=max).contains(v)))
                        .collect::<Option<Vec<i64>>>()
                        .ok_or_else(|| self.error("bad array element"))
                };
                Ok(match array {
                    Some(TagType::ByteArray) => Tag::ByteArray(numbers(i8::MAX.into())?.into_iter().map(|v| v as i8).collect()),
                    Some(TagType::IntArray) => Tag::IntArray(numbers(i32::MAX.into())?.into_iter().map(|v| v as i32).collect()),
                    Some(_) => Tag::LongArray(numbers(i64::MAX)?),
                    None => {
                        let element = items.first().map_or(TagType::End, Tag::tag_type);
                        Tag::List(List::from_tags(element, items)?)
                    }
                })
            }
            Some('"' | '\'') => Ok(Tag::String(self.quoted()?)),
            _ => {
                let word = self.word();
                if word.is_empty() {
                    return Err(self.error("expected a value"));
                }
                Ok(literal(&word))
            }
        }
    }
}

/// A number with its type letter, `true` or `false`, or else a string.
fn literal(word: &str) -> Tag {
    match word {
        "true" => return Tag::Byte(1),
        "false" => return Tag::Byte(0),
        _ => {}
    }
    let (body, suffix) = match word.char_indices().next_back() {
        Some((i, c)) if "bBsSlLfFdD".contains(c) => (&word[..i], Some(c.to_ascii_lowercase())),
        _ => (word, None),
    };
    let numeric = body.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c)) || body == "NaN" || body == "inf";
    let tag = match suffix {
        _ if !numeric => None,
        Some('b') => body.parse().ok().map(Tag::Byte),
        Some('s') => body.parse().ok().map(Tag::Short),
        Some('l') => body.parse().ok().map(Tag::Long),
        Some('f') => body.parse().ok().map(Tag::Float),
        Some('d') => body.parse().ok().map(Tag::Double),
        _ => body.parse().ok().map(Tag::Int).or_else(|| {
            body.contains(['.', 'e', 'E']).then(|| body.parse().ok().map(Tag::Double)).flatten()
        }),
    };
    // `inf` ends in a type letter itself.
    let tag = tag.or_else(|| word.ends_with("inff").then(|| Tag::Float(if word.starts_with('-') { f32::NEG_INFINITY } else { f32::INFINITY })));
    tag.unwrap_or_else(|| Tag::String(word.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NamedTag;

    #[test]
    fn what_is_written_reads_back() {
        let tag = Tag::Compound(Compound::from([
            ("b".to_string(), Tag::Byte(-1)),
            ("s".to_string(), Tag::Short(300)),
            ("i".to_string(), Tag::Int(-70000)),
            ("l".to_string(), Tag::Long(1 << 40)),
            ("f".to_string(), Tag::Float(1.5)),
            ("d d".to_string(), Tag::Double(-2.25e20)),
            ("t".to_string(), Tag::String("a \"b\"\n\\c \u{1}".to_string())),
            ("ba".to_string(), Tag::ByteArray(vec![1, -2])),
            ("ia".to_string(), Tag::IntArray(vec![3])),
            ("la".to_string(), Tag::LongArray(vec![])),
            ("list".to_string(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(Compound::new())]).unwrap())),
        ]));
        let named = NamedTag { name: "Item".into(), tag: tag.clone() };
        for text in [named.to_string(), format!("{named:#}")] {
            assert_eq!(parse_snbt(&text).unwrap(), [(Some("Item".to_string()), tag.clone())], "{text}");
        }
        assert_eq!(parse_snbt("20.0f\nName: \"x\"").unwrap(), [(None, Tag::Float(20.0)), (Some("Name".to_string()), Tag::String("x".into()))]);
    }

    #[test]
    fn ordinary_text_is_not_a_tag() {
        for text in ["hello", "https://example.com/a", "two words", "{a:1", "[1, 2b]"] {
            assert!(parse_snbt(text).is_err(), "{text}");
        }
    }
}

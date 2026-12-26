//! Reading the tags of the block table straight from its bytes, one after the other. (A tree of all of them, made first,
//! took longer than the tables made from it.) What is read is taken off the front of `bytes`; `None` is for bytes that
//! are no tags.

use mctk_nbt::TagType;

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (taken, rest) = bytes.split_at_checked(n)?;
    *bytes = rest;
    Some(taken)
}

/// A type.
fn kind(bytes: &mut &[u8]) -> Option<TagType> {
    TagType::from_id(take(bytes, 1)?[0])
}

/// A length that takes `n` bytes.
fn length(bytes: &mut &[u8], n: usize) -> Option<usize> {
    Some(take(bytes, n)?.iter().fold(0, |sum, b| sum << 8 | usize::from(*b)))
}

/// A tag's value as its bytes (a string's without its length).
fn value<'a>(bytes: &mut &'a [u8], of: TagType) -> Option<&'a [u8]> {
    let from = *bytes;
    let size = match of {
        TagType::End => return None,
        TagType::Byte => 1,
        TagType::Short => 2,
        TagType::Int | TagType::Float => 4,
        TagType::Long | TagType::Double => 8,
        TagType::String => length(bytes, 2)?,
        TagType::ByteArray => length(bytes, 4)?,
        TagType::IntArray => length(bytes, 4)?.checked_mul(4)?,
        TagType::LongArray => length(bytes, 4)?.checked_mul(8)?,
        TagType::List => {
            let of = kind(bytes)?;
            for _ in 0..length(bytes, 4)? {
                value(bytes, of)?;
            }
            return Some(&from[..from.len() - bytes.len()]);
        }
        TagType::Compound => {
            while next(bytes)?.is_some() {}
            return Some(&from[..from.len() - bytes.len()]);
        }
    };
    take(bytes, size)
}

/// The next tag of a compound: its name, its type and its value. `Some(None)` after the last.
#[allow(clippy::type_complexity)]
pub fn next<'a>(bytes: &mut &'a [u8]) -> Option<Option<(&'a [u8], TagType, &'a [u8])>> {
    let of = kind(bytes)?;
    if of == TagType::End {
        return Some(None);
    }
    let name = value(bytes, TagType::String)?;
    Some(Some((name, of, value(bytes, of)?)))
}

/// How many compounds a list has; the first one's tags are next.
pub fn compounds(bytes: &mut &[u8]) -> Option<usize> {
    let of = kind(bytes)?;
    let count = length(bytes, 4)?;
    (count == 0 || of == TagType::Compound).then_some(count)
}

/// A name's or a string's text.
pub fn text(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes).ok().map(str::to_string)
}

/// A whole number of any size.
pub fn number(bytes: &[u8]) -> Option<i64> {
    let (first, rest) = bytes.split_first()?;
    Some(rest.iter().fold(i64::from(*first as i8), |sum, b| sum << 8 | i64::from(*b)))
}

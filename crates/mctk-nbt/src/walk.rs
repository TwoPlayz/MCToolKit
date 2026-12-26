//! Goes through Java NBT bytes without making tags of them, for code that wants a few values out
//! of a large tree (a chunk's blocks, not its light or its block entities).

use crate::{MAX_DEPTH, TagType, mutf8};

/// A place in the bytes of a tree.
///
/// What it passes over is checked as [`crate::from_bytes`] checks it: a tree walked to its end is
/// one that reads. A method gives `None` where that would fail, and the walk ends there.
pub struct Walker<'a> {
    bytes: &'a [u8],
    at: usize,
    /// How many compounds and lists the place is inside of.
    depth: usize,
}

impl<'a> Walker<'a> {
    /// At the value of the root tag, which has to be a compound (see [`Walker::compound`]).
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        let mut w = Walker { bytes, at: 0, depth: 0 };
        if w.tag_type()? != TagType::Compound {
            return None;
        }
        w.string()?;
        Some(w)
    }

    /// Where in the bytes the place is.
    #[inline]
    pub fn at(&self) -> usize {
        self.at
    }

    #[inline]
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let taken = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }

    #[inline]
    fn tag_type(&mut self) -> Option<TagType> {
        TagType::from_id(self.take(1)?[0])
    }

    /// The length an array or a list starts with.
    #[inline]
    fn len(&mut self) -> Option<usize> {
        usize::try_from(i32::from_be_bytes(self.take(4)?.try_into().ok()?)).ok()
    }

    /// A byte tag's value.
    #[inline]
    pub fn byte(&mut self) -> Option<i8> {
        Some(self.take(1)?[0] as i8)
    }

    /// A string as it is stored: the text itself, unless it holds more than plain characters.
    #[inline]
    pub fn string(&mut self) -> Option<&'a [u8]> {
        let n = u16::from_be_bytes(self.take(2)?.try_into().ok()?);
        let text = self.take(n as usize)?;
        (text.is_ascii() || mutf8::decode(text).is_ok()).then_some(text)
    }

    /// The bytes of a long array, eight to a number.
    #[inline]
    pub fn longs(&mut self) -> Option<&'a [u8]> {
        let n = self.len()?;
        self.take(n.checked_mul(8)?)
    }

    /// Goes through the compound here to its end. `each` is given the type and the name of every
    /// entry with the walker at its value, and has to go over that (see [`Walker::skip`]).
    #[inline]
    pub fn compound(
        &mut self,
        mut each: impl FnMut(&mut Self, TagType, &'a [u8]) -> Option<()>,
    ) -> Option<()> {
        self.depth += 1;
        loop {
            let ty = self.tag_type()?;
            if ty == TagType::End {
                break;
            }
            let name = self.string()?;
            if self.depth > MAX_DEPTH {
                return None;
            }
            each(self, ty, name)?;
        }
        self.depth -= 1;
        Some(())
    }

    /// Goes through the list here. `each` is given the type of its elements with the walker at the
    /// next of them, and has to go over that one.
    #[inline]
    pub fn list(
        &mut self,
        mut each: impl FnMut(&mut Self, TagType) -> Option<()>,
    ) -> Option<()> {
        let ty = self.tag_type()?;
        let n = self.len()?;
        self.depth += 1;
        if n > 0 && (ty == TagType::End || self.depth > MAX_DEPTH) {
            return None;
        }
        for _ in 0..n {
            each(self, ty)?;
        }
        self.depth -= 1;
        Some(())
    }

    /// Goes over a value of the given type, whatever is in it.
    pub fn skip(&mut self, ty: TagType) -> Option<()> {
        let n = match ty {
            TagType::End => return None,
            TagType::List => return self.list(|w, ty| w.skip(ty)),
            TagType::Compound => return self.compound(|w, ty, _| w.skip(ty)),
            TagType::String => return self.string().map(|_| ()),
            TagType::Byte => 1,
            TagType::Short => 2,
            TagType::Int | TagType::Float => 4,
            TagType::Long | TagType::Double => 8,
            TagType::ByteArray => self.len()?,
            TagType::IntArray => self.len()?.checked_mul(4)?,
            TagType::LongArray => self.len()?.checked_mul(8)?,
        };
        self.take(n).map(|_| ())
    }
}

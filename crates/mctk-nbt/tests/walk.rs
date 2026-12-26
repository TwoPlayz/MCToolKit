//! The walker against the reader: it gets through what the reader takes, and through nothing else.

use mctk_nbt::{
    Compound, Flavor, List, NamedTag, Tag, TagType, Walker, from_bytes, to_bytes, value_from_bytes,
};

/// Every kind of tag, some of them in each other, and text with more than plain characters in it.
fn sample() -> NamedTag {
    let compound = |tags: Vec<(&str, Tag)>| -> Compound {
        tags.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    };
    let list = |ty, items| Tag::List(List::from_tags(ty, items).unwrap());
    let inner = compound(vec![
        ("x", Tag::Int(-3)),
        ("é\u{1F600}\0", Tag::String("\u{1F600}".into())),
    ]);
    let shorts = vec![Tag::Short(1), Tag::Short(-1)];
    let lists = vec![list(TagType::Short, shorts), list(TagType::End, vec![])];
    let root = compound(vec![
        ("byte", Tag::Byte(-1)),
        ("short", Tag::Short(300)),
        ("int", Tag::Int(i32::MIN)),
        ("long", Tag::Long(i64::MAX)),
        ("float", Tag::Float(1.5)),
        ("double", Tag::Double(-0.25)),
        ("bytes", Tag::ByteArray(vec![1, -2, 3])),
        ("text", Tag::String("plain".into())),
        ("compounds", list(TagType::Compound, vec![Tag::Compound(inner)])),
        ("lists", list(TagType::List, lists)),
        ("ints", Tag::IntArray(vec![1, 2, 3])),
        ("longs", Tag::LongArray(vec![-1, 0, 1])),
    ]);
    NamedTag {
        name: "root".into(),
        tag: Tag::Compound(root),
    }
}

fn walks(bytes: &[u8]) -> bool {
    Walker::new(bytes).is_some_and(|mut w| w.skip(TagType::Compound).is_some())
}

/// Whether it reads, as a compound (a walk starts in nothing else).
fn reads(bytes: &[u8]) -> bool {
    from_bytes(bytes, Flavor::Java).is_ok_and(|t| t.tag.tag_type() == TagType::Compound)
}

#[test]
fn walks_what_reads_and_nothing_else() {
    let bytes = to_bytes(&sample(), Flavor::Java).unwrap();
    assert!(walks(&bytes));
    for end in 0..bytes.len() {
        assert!(!walks(&bytes[..end]) && !reads(&bytes[..end]), "cut off at {end}");
    }
    // Any one byte wrong: a type, a length, a character.
    let mut fine = 0;
    for at in 0..bytes.len() {
        for value in [0, 1, 3, 8, 9, 10, 12, 13, 0x41, 0x7f, 0x80, 0xa0, 0xc0, 0xe0, 0xed, 0xff] {
            let mut wrong = bytes.clone();
            wrong[at] = value;
            assert_eq!(walks(&wrong), reads(&wrong), "byte {at} set to {value}");
            fine += usize::from(walks(&wrong));
        }
    }
    assert!(fine > 100, "some of them still read");
}

#[test]
fn stops_at_the_same_depth() {
    for depth in 505..520 {
        let mut lists = vec![10, 0, 0, 9, 0, 1, b'a'];
        lists.extend([9, 0, 0, 0, 1].repeat(depth));
        // (The innermost one is empty.)
        lists.extend([0; 6]);
        let mut compounds = vec![10, 0, 0];
        compounds.extend([10, 0, 1, b'a'].repeat(depth + 1));
        compounds.extend(vec![0; depth + 2]);
        for bytes in [lists, compounds] {
            assert_eq!(reads(&bytes), depth < 512, "{depth} deep");
            assert_eq!(walks(&bytes), depth < 512, "{depth} deep");
        }
    }
}

#[test]
fn finds_values_that_read_as_in_the_tree() {
    let tree = sample();
    let bytes = to_bytes(&tree, Flavor::Java).unwrap();
    let mut found = Vec::new();
    let mut w = Walker::new(&bytes).unwrap();
    let end = w.compound(|w, ty, name| {
        let at = w.at();
        w.skip(ty)?;
        let value = value_from_bytes(ty, &bytes[at..w.at()], Flavor::Java).unwrap();
        found.push((String::from_utf8(name.to_vec()).unwrap(), value));
        Some(())
    });
    assert_eq!((end, w.at()), (Some(()), bytes.len()));
    let all = tree.tag.as_compound().unwrap();
    assert!(found.iter().map(|(k, v)| (k, v)).eq(all.iter()));
}

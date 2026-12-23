//! The header word of an Xbox 360 `savegame.dat` and the terminator behind the XMem frames.
//!
//! Two real files were measured (frame bytes counted by walking the 32 KiB frames):
//! * a converted save: 9,258,551 frame bytes, word 9,258,564, no padding after the terminator;
//! * a genuine console save: 9,429,715 frame bytes, word 9,429,728, 284 bytes of padding after it
//!   (9,430,016 bytes in all). A second genuine save, 1,302,016 bytes, had 88. Both files are a whole
//!   number of 512-byte sectors, so the writer pads to that.
//!
//! Both satisfy `word = frames + 13` (8 header bytes + frames + 5-byte zero terminator).

use mctk_console::{Xbox360SaveHeader, compress_xbox360, decompress_xbox360};

#[test]
fn header_word_matches_both_measured_files() {
    let converted = Xbox360SaveHeader::for_stream(9_258_551, 13_477_318);
    assert_eq!(converted.compressed_len, 9_258_564);
    assert_eq!(converted.reserved, 0);
    assert_eq!(converted.decompressed_len, 13_477_318);
    assert_eq!(converted.end_offset(), 9_258_568); // the converted save's file size

    let console = Xbox360SaveHeader::for_stream(9_429_715, 52_256_226);
    assert_eq!(console.compressed_len, 9_429_728);
    assert_eq!(console.end_offset(), 9_429_732); // the console's file is 9,430,016: padded after this
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 131 % 251) as u8).collect()
}

#[test]
fn written_file_ends_in_the_terminator_and_is_padded_to_whole_sectors() {
    for len in [1usize, 100, 0x8000, 0x8001, 3 * 0x8000 + 77] {
        let archive = sample(len);
        let file = compress_xbox360(&archive);
        let header = Xbox360SaveHeader::parse(&file).unwrap();
        assert_eq!(file.len() % 512, 0, "len {len}: whole sectors");
        assert!(file.len() >= header.end_offset() && file.len() - header.end_offset() < 512, "len {len}: only as much padding as fills the sector");
        assert_eq!(&file[header.end_offset() - 5..header.end_offset()], &[0u8; 5], "len {len}: zero terminator");
        assert_eq!(header.decompressed_len as usize, len);
        assert_eq!(decompress_xbox360(&file).unwrap(), archive, "len {len}");
    }
}

#[test]
fn padding_after_the_recorded_size_is_ignored() {
    // A genuine console save is padded after its terminator; so was the 289 bytes seen in the sample.
    let archive = sample(70_000);
    let mut file = compress_xbox360(&archive);
    file.extend((0..284u32).map(|i| if i < 5 { 0 } else { 0xff }));
    assert_eq!(decompress_xbox360(&file).unwrap(), archive);
}

#[test]
fn a_file_shorter_than_its_recorded_size_is_rejected() {
    let file = compress_xbox360(&sample(70_000));
    let end = Xbox360SaveHeader::parse(&file).unwrap().end_offset();
    assert!(decompress_xbox360(&file[..end - 1]).is_err());
    assert!(decompress_xbox360(&file[..8]).is_err());
}

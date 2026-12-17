//! The closed hand shown while a view is dragged. Windows has no grab cursor of its own
//! (egui's comes out as the four-arrow one), so it is made here.

use eframe::egui;

/// Shows the closed hand for this frame; call it every frame the drag goes on.
pub fn grabbing(ctx: &egui::Context) {
    // (Asked for as usual first: what shows without the hand, and what egui changes back from.)
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    #[cfg(windows)]
    hand::show();
    // (egui sets its own cursor when the drag starts, after this frame: the next one puts the
    // hand back, whether or not the pointer has moved.)
    ctx.request_repaint();
}

#[cfg(windows)]
mod hand {
    use std::ffi::c_void;

    /// X black, o white, anything else see-through.
    const ART: [&[u8]; 15] = [
        b"....XX.XX.XX....",
        b"...XooXooXooXX..",
        b"...XooXooXooXoX.",
        b"....XooooooooooX",
        b".XX.XooooooooooX",
        b"XooXXooooooooooX",
        b"XoooXooooooooooX",
        b".XoooooooooooooX",
        b"..XooooooooooooX",
        b"..XoooooooooooX.",
        b"...XooooooooooX.",
        b"....XooooooooX..",
        b".....XoooooooX..",
        b".....XoooooooX..",
        b".....XXXXXXXXX..",
    ];

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateCursor(instance: *mut c_void, x: i32, y: i32, width: i32, height: i32, and: *const u8, xor: *const u8) -> *mut c_void;
        fn SetCursor(cursor: *mut c_void) -> *mut c_void;
    }

    /// The two one-bit pictures of a 32 x 32 cursor.
    pub(super) fn masks() -> ([u8; 128], [u8; 128]) {
        let (mut and, mut xor) = ([0xFF_u8; 128], [0_u8; 128]);
        for (y, row) in ART.iter().enumerate() {
            for (x, &c) in row.iter().enumerate() {
                let (at, bit) = (y * 4 + x / 8, 0x80_u8 >> (x % 8));
                if c == b'X' || c == b'o' {
                    and[at] &= !bit;
                }
                if c == b'o' {
                    xor[at] |= bit;
                }
            }
        }
        (and, xor)
    }

    pub(super) fn show() {
        static HAND: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let hand = *HAND.get_or_init(|| {
            let (and, xor) = masks();
            // SAFETY: both masks are 32 rows of 32 bits, as the size says; they are copied.
            unsafe { CreateCursor(std::ptr::null_mut(), 8, 6, 32, 32, and.as_ptr(), xor.as_ptr()) as usize }
        });
        if hand != 0 {
            // SAFETY: a cursor made above and never destroyed.
            unsafe { SetCursor(hand as *mut c_void) };
        }
    }
}

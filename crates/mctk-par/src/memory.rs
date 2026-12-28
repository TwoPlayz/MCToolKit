//! The memory of a program with many threads at work: [`Memory`], for `#[global_allocator]`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

/// The system's allocator, but larger blocks that are given back are kept for a moment, for the next one that asks for one of
/// their size. (Windows' heap hands the memory of each back to Windows at once and fetches it anew for the next, page by page
/// and one thread after the other. With it kept, a dozen threads that read chunks get nearly half as many more of them done.)
pub struct Memory;

/// Blocks this large are kept, from the smallest to the largest. (With smaller ones the system is quick, and the few that
/// are larger are not worth keeping.)
const SMALLEST: usize = 1 << 10;
const LARGEST: usize = 1 << 24;

/// The sizes blocks come in: four to each doubling, so no more than a fifth of one is left unused.
const SIZES: usize = 14 * 4 + 1;

/// What the system aligns every block to by itself.
const ALIGN: usize = 2 * std::mem::size_of::<usize>();

/// The most bytes kept of one size. (Less in a 32-bit program, which has 2 GB of addresses for all it does.)
const MOST: usize = if cfg!(target_pointer_width = "32") { 4 << 20 } else { 32 << 20 };

/// How often what was not needed since the last time is given back to the system.
const EVERY: Duration = Duration::from_secs(1);

/// How often a thread tries for a list another has in hand. (It has it for a moment only.)
const TRIES: usize = 64;

/// The blocks kept of one size. (Each size on cache lines of its own: the threads that want others are not slowed down.)
#[repr(align(128))]
struct Kept(Mutex<List>);

struct List {
    /// The first of them, which begins with where the second is, and so on.
    first: *mut u8,
    many: usize,
    /// The fewest there were since what is not needed was last given back.
    least: usize,
}

// SAFETY: the blocks in a list belong to nobody but the list, whichever thread put them there.
unsafe impl Send for List {}

static KEPT: [Kept; SIZES] = [const {
    Kept(Mutex::new(List {
        first: null_mut(),
        many: 0,
        least: 0,
    }))
}; SIZES];

/// Something was kept since [`tend`]'s thread last looked.
static ANY: AtomicBool = AtomicBool::new(false);

/// Which of the sizes a block has (`None`: it is the system's business alone).
fn size_of(block: Layout) -> Option<usize> {
    if !(SMALLEST..=LARGEST).contains(&block.size()) || block.align() > ALIGN {
        return None;
    }
    let last = block.size() - 1;
    let doubling = last.ilog2() as usize;
    let quarter = last >> (doubling - 2) & 3;
    // (The smallest is the last quarter of its doubling.)
    Some((doubling - 9) * 4 + quarter - 3)
}

/// A whole block of a size, as the system knows it.
fn whole(size: usize) -> Layout {
    let (doubling, quarter) = ((size + 3) / 4 + 9, (size + 3) % 4);
    // SAFETY: a power of two, and far from too large.
    unsafe { Layout::from_size_align_unchecked((5 + quarter) << (doubling - 2), ALIGN) }
}

/// The blocks kept of one size, or `None` while another thread has them in hand: then the system is asked. (Nobody waits for
/// them. When a program ends its other threads are stopped wherever they are, one of them maybe with a list in hand: the last
/// thread, still giving back what it had, would wait for that one for ever.)
fn list(size: usize) -> Option<MutexGuard<'static, List>> {
    for _ in 0..TRIES {
        match KEPT[size].0.try_lock() {
            Ok(list) => return Some(list),
            Err(TryLockError::Poisoned(list)) => return Some(list.into_inner()),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
    None
}

/// One of the blocks kept of a size.
fn kept(size: usize) -> Option<*mut u8> {
    list(size)?.take()
}

impl List {
    fn take(&mut self) -> Option<*mut u8> {
        let block = self.first;
        if block.is_null() {
            return None;
        }
        // SAFETY: it is in the list, so it is ours and begins with where the next one is (see `put`).
        self.first = unsafe { block.cast::<*mut u8>().read() };
        self.many -= 1;
        self.least = self.least.min(self.many);
        Some(block)
    }

    /// # Safety
    /// `block` is a whole one of this list's size, and nobody's any more.
    unsafe fn put(&mut self, block: *mut u8) {
        // SAFETY: every size has room for an address, and is aligned for one.
        unsafe { block.cast::<*mut u8>().write(self.first) };
        self.first = block;
        self.many += 1;
    }
}

/// Keeps a block, unless there are enough of its size.
///
/// # Safety
/// As for [`List::put`].
unsafe fn keep(size: usize, block: *mut u8) -> bool {
    {
        let Some(mut list) = list(size) else { return false };
        if list.many >= MOST / whole(size).size() {
            return false;
        }
        // SAFETY: as the caller says.
        unsafe { list.put(block) };
    }
    if !ANY.load(Ordering::Relaxed) {
        ANY.store(true, Ordering::Release);
    }
    true
}

/// A block from the system. When it has no more, it is asked again once all that is kept went back to it.
fn from_system(mut ask: impl FnMut() -> *mut u8) -> *mut u8 {
    let block = ask();
    if !block.is_null() {
        return block;
    }
    give_all_back();
    ask()
}

// SAFETY: a block comes from the system, or from a list that got it from there. Which size it has follows from its layout
// alone, so it goes back to where it came from as what it was there. One in a list belongs to nobody till it is taken out,
// and is as large as all of that list are.
unsafe impl GlobalAlloc for Memory {
    unsafe fn alloc(&self, block: Layout) -> *mut u8 {
        let Some(size) = size_of(block) else {
            // SAFETY: as the caller says.
            return from_system(|| unsafe { System.alloc(block) });
        };
        // SAFETY: no size is 0.
        kept(size).unwrap_or_else(|| from_system(|| unsafe { System.alloc(whole(size)) }))
    }

    unsafe fn alloc_zeroed(&self, block: Layout) -> *mut u8 {
        let Some(size) = size_of(block) else {
            // SAFETY: as the caller says.
            return from_system(|| unsafe { System.alloc_zeroed(block) });
        };
        match kept(size) {
            Some(at) => {
                // SAFETY: a block of this size has at least as many bytes.
                unsafe { at.write_bytes(0, block.size()) };
                at
            }
            // SAFETY: no size is 0.
            None => from_system(|| unsafe { System.alloc_zeroed(whole(size)) }),
        }
    }

    unsafe fn dealloc(&self, at: *mut u8, block: Layout) {
        // SAFETY: `at` is what `alloc` gave for this layout: a whole block of that size, or one the system knows by it.
        unsafe {
            match size_of(block) {
                Some(size) if keep(size, at) => {}
                Some(size) => System.dealloc(at, whole(size)),
                None => System.dealloc(at, block),
            }
        }
    }

    unsafe fn realloc(&self, at: *mut u8, block: Layout, bytes: usize) -> *mut u8 {
        // SAFETY: the caller says `bytes` is no larger than a layout may be.
        let wanted = unsafe { Layout::from_size_align_unchecked(bytes, block.align()) };
        match (size_of(block), size_of(wanted)) {
            // (There is room for it already, or it needs all of the room there is.)
            (Some(size), Some(new)) if size == new => at,
            // SAFETY: as the caller says. (It is as it was when there is no larger one.)
            (None, None) => from_system(|| unsafe { System.realloc(at, block, bytes) }),
            // SAFETY: both have room for as many bytes as the smaller has, and they are two blocks.
            _ => unsafe {
                let to = self.alloc(wanted);
                if !to.is_null() {
                    copy_nonoverlapping(at, to, block.size().min(bytes));
                    self.dealloc(at, block);
                }
                to
            },
        }
    }
}

/// Gives back to the system what was not needed since the last time. Whether there is any left.
fn give_back() -> bool {
    let mut left = false;
    for size in 0..SIZES {
        let mut spare = list(size).map_or(0, |list| list.least);
        while spare > 0 {
            // (Some at a time: a thread that wants one meanwhile does not wait for all of them to go.)
            let mut some = [null_mut(); 32];
            let mut n = 0;
            if let Some(mut list) = list(size) {
                while let Some(block) = (n < some.len().min(spare)).then(|| list.take()).flatten() {
                    some[n] = block;
                    n += 1;
                }
            }
            if n == 0 {
                break;
            }
            for block in &some[..n] {
                // SAFETY: it was in this size's list, so the system gave it as a whole block of the size.
                unsafe { System.dealloc(*block, whole(size)) };
            }
            spare -= n;
        }
        // (One another thread has in hand has something in it, or soon will.)
        left |= list(size).is_none_or(|mut list| {
            list.least = list.many;
            list.many > 0
        });
    }
    left
}

/// Gives all that is kept back to the system, needed or not.
fn give_all_back() {
    for size in 0..SIZES {
        while let Some(block) = kept(size) {
            // SAFETY: as in `give_back`.
            unsafe { System.dealloc(block, whole(size)) };
        }
    }
}

/// From now on, what [`Memory`] keeps goes back to the system once it was not needed for a second or two. Once, as the
/// program starts.
pub fn tend() {
    // (It looks each time, whether something was kept or not, and nobody wakes it: when a program ends this thread is stopped
    // before the last one gives back what it had, and on Windows 7 who wakes a stopped thread waits for it for ever.)
    let tends = || {
        loop {
            std::thread::sleep(EVERY);
            if ANY.swap(false, Ordering::AcqRel) && give_back() {
                ANY.store(true, Ordering::Release);
            }
        }
    };
    let _ = std::thread::Builder::new().name("memory".into()).spawn(tends);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_block_has_the_smallest_size_with_room_for_it() {
        assert_eq!(whole(0).size(), SMALLEST);
        assert_eq!(whole(SIZES - 1).size(), LARGEST);
        let bytes = |n: usize| Layout::from_size_align(n, 8).unwrap();
        for size in 1..SIZES {
            let (below, own) = (whole(size - 1).size(), whole(size).size());
            assert!(below < own && own * 4 <= below * 5);
            for n in [below + 1, (below + own) / 2, own] {
                assert_eq!(size_of(bytes(n)), Some(size), "{n} bytes");
            }
        }
        assert_eq!(size_of(bytes(SMALLEST)), Some(0));
        for other in [bytes(0), bytes(SMALLEST - 1), bytes(LARGEST + 1), Layout::from_size_align(4096, 32).unwrap()] {
            assert_eq!(size_of(other), None);
        }
    }

    /// Many threads take blocks of all sizes, make them larger and smaller, and give back each other's: what is written in one
    /// stays there. Then all that was kept goes back to the system. (One test: they share the lists.)
    #[test]
    fn blocks_keep_what_is_in_them_and_go_back() {
        struct Block(*mut u8, Layout, u8);
        // SAFETY: only the one that has it uses it.
        unsafe impl Send for Block {}
        let filled = |b: &Block| {
            // SAFETY: the block is ours, all of it was written.
            let bytes = unsafe { std::slice::from_raw_parts(b.0, b.1.size()) };
            assert!(bytes.iter().all(|v| *v == b.2), "{} bytes", b.1.size());
        };
        let shared = Mutex::new(Vec::<Block>::new());
        std::thread::scope(|s| {
            for thread in 0..8u64 {
                let shared = &shared;
                s.spawn(move || {
                    let mut dice = thread * 7919 + 1;
                    let mut roll = |n: u64| {
                        dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                        (dice >> 33) % n
                    };
                    for i in 0..3000 {
                        let size = 1 + (roll(1000) << roll(9)) as usize + roll(9) as usize;
                        let layout = Layout::from_size_align(size, 1 << roll(6)).unwrap();
                        let mark = i as u8;
                        // SAFETY: each block is used as large as it was asked for, and given back once.
                        unsafe {
                            let at = if roll(2) == 0 {
                                Memory.alloc(layout)
                            } else {
                                let at = Memory.alloc_zeroed(layout);
                                filled(&Block(at, layout, 0));
                                at
                            };
                            assert_eq!(at as usize % layout.align(), 0);
                            at.write_bytes(mark, size);
                            let mut mine = Block(at, layout, mark);
                            if roll(3) == 0 {
                                let new = 1 + (roll(1000) << roll(9)) as usize;
                                let to = Memory.realloc(at, layout, new);
                                filled(&Block(to, Layout::from_size_align(size.min(new), 1).unwrap(), mark));
                                to.write_bytes(mark, new);
                                mine = Block(to, Layout::from_size_align(new, layout.align()).unwrap(), mark);
                            }
                            let other = {
                                let mut all = shared.lock().unwrap();
                                all.push(mine);
                                let n = roll(all.len() as u64) as usize;
                                (all.len() > 200).then(|| all.swap_remove(n))
                            };
                            if let Some(other) = other {
                                filled(&other);
                                Memory.dealloc(other.0, other.1);
                            }
                        }
                    }
                });
            }
        });
        for b in shared.into_inner().unwrap() {
            filled(&b);
            // SAFETY: as above.
            unsafe { Memory.dealloc(b.0, b.1) };
        }
        let kept = || (0..SIZES).map(|size| list(size).unwrap().many * whole(size).size()).collect::<Vec<_>>();
        assert!(kept().iter().any(|n| *n > 0) && kept().iter().all(|n| *n <= MOST));
        // What was there all the while goes at once, the rest after it was not needed for as long again.
        give_back();
        assert!(!give_back());
        assert!(kept().iter().all(|n| *n == 0));
        // When the system has no more, all goes at once, and it is asked again.
        for size in [0, 9, 20] {
            // SAFETY: given back as it was got.
            unsafe { Memory.dealloc(Memory.alloc(whole(size)), whole(size)) };
        }
        assert_eq!(kept().iter().filter(|n| **n > 0).count(), 3);
        let mut left = Vec::new();
        assert!(from_system(|| { left.push(kept().iter().sum::<usize>()); null_mut() }).is_null());
        assert!(left.len() == 2 && left[0] > 0 && left[1] == 0);
    }
}

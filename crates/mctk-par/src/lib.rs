//! The one way MCToolKit spreads work over the cores.
//!
//! Every conversion (any edition to any other), the database writer and the scans that a conversion
//! runs go through the three functions here, so they all behave the same:
//!
//! * the work is handed out as it is wanted, in runs that shrink towards the end, so a core that
//!   drew cheap chunks (open ocean) simply takes more and none sits idle while another finishes a
//!   city; there is no up-front split into one slice per core;
//! * results come back in the order of the input, whatever core was quicker, so the output of a
//!   conversion does not depend on the machine;
//! * the first error (or a cancel) stops every worker at its next item and is the one reported.
//!
//! [`map`] returns one result per item, [`pieces`] keeps a running state per run of items (counting,
//! scanning) and [`stream`] hands results to the caller in order while the rest is still being
//! worked on, holding only a window of them in memory.

pub mod memory;

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Condvar, Mutex, OnceLock};

/// Whether the run should stop: `Some(error)` when it should (the user pressed Cancel), else `None`.
/// Checked before every item.
pub type Cancel<'a, E> = &'a (dyn Fn() -> Option<E> + Sync);

/// For work that cannot be cancelled.
pub fn never<E>() -> Option<E> {
    None
}

/// The number of workers: one per core.
pub fn threads() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// The longest run of items one worker takes at once.
const LONGEST_RUN: usize = 256;

/// Why a worker stopped.
enum Halt<E> {
    /// Another worker failed, or the run was cancelled; its error is the one reported.
    Elsewhere,
    Error(E),
}

impl<E> From<E> for Halt<E> {
    fn from(e: E) -> Self {
        Halt::Error(e)
    }
}

/// What the workers of one run share.
struct Run<'a, E> {
    next: AtomicUsize,
    failed: AtomicBool,
    first_error: Mutex<Option<E>>,
    cancel: Cancel<'a, E>,
}

impl<'a, E> Run<'a, E> {
    fn new(cancel: Cancel<'a, E>) -> Self {
        Run { next: AtomicUsize::new(0), failed: AtomicBool::new(false), first_error: Mutex::new(None), cancel }
    }

    fn fail(&self, e: E) {
        self.first_error.lock().expect("error slot").get_or_insert(e);
        self.failed.store(true, Ordering::Release);
    }

    /// Before an item: stop if the run has failed or was cancelled.
    fn check(&self) -> Result<(), Halt<E>> {
        if self.failed.load(Ordering::Acquire) {
            return Err(Halt::Elsewhere);
        }
        if let Some(e) = (self.cancel)() {
            self.fail(e);
            return Err(Halt::Elsewhere);
        }
        Ok(())
    }

    fn finish(self) -> Result<(), E> {
        match self.first_error.into_inner().expect("error slot") {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// How `0..len` is cut into the runs the workers take, one after another: long while there is
/// plenty left, one item at a time at the end, so a core that is done early takes more and none waits
/// while another finishes. The cuts depend only on the length and the number of cores.
fn plan(len: usize) -> Vec<Range<usize>> {
    let workers = threads();
    let mut runs = Vec::new();
    let mut start = 0;
    while start < len {
        let take = ((len - start) / (workers * 8)).clamp(1, LONGEST_RUN);
        runs.push(start..start + take);
        start += take;
    }
    runs
}

/// Runs `body` for each of `count` runs on every core, the runs taken in order; the results in the
/// order of the runs.
fn drive<P: Send, E: Send>(count: usize, cancel: Cancel<E>, body: impl Fn(&Run<E>, usize) -> Result<P, Halt<E>> + Sync) -> Result<Vec<P>, E> {
    let run = Run::new(cancel);
    let workers = threads().min(count).max(1);
    let mut done: Vec<(usize, P)> = Vec::with_capacity(count);
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let k = run.next.fetch_add(1, Ordering::Relaxed);
                        if k >= count {
                            break;
                        }
                        match body(&run, k) {
                            Ok(p) => mine.push((k, p)),
                            Err(Halt::Elsewhere) => break,
                            Err(Halt::Error(e)) => {
                                run.fail(e);
                                break;
                            }
                        }
                    }
                    mine
                })
            })
            .collect();
        for h in handles {
            done.extend(h.join().expect("a worker"));
        }
    });
    run.finish()?;
    done.sort_by_key(|(k, _)| *k);
    Ok(done.into_iter().map(|(_, p)| p).collect())
}

/// `work` for every item on every core; the results in the order of the items.
pub fn map<T: Sync, R: Send, E: Send>(items: &[T], cancel: Cancel<E>, work: impl Fn(&T) -> Result<R, E> + Sync) -> Result<Vec<R>, E> {
    let plan = plan(items.len());
    let parts = drive(plan.len(), cancel, |run, k| {
        let range = plan[k].clone();
        let mut out = Vec::with_capacity(range.len());
        for item in &items[range] {
            run.check()?;
            out.push(work(item)?);
        }
        Ok(out)
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// Every item added into a state of its own (`init`) by `step`, one state per run of items, the
/// states in the order of the runs: for counting and scanning, where a result per item would cost
/// more than the work. Adding the states up in order gives the same total every time.
pub fn pieces<T: Sync, W: Send, E: Send>(items: &[T], cancel: Cancel<E>, init: impl Fn() -> W + Sync, step: impl Fn(&mut W, &T) -> Result<(), E> + Sync) -> Result<Vec<W>, E> {
    let plan = plan(items.len());
    drive(plan.len(), cancel, |run, k| {
        let mut state = init();
        for item in &items[plan[k].clone()] {
            run.check()?;
            step(&mut state, item)?;
        }
        Ok(state)
    })
}

/// Cuts `items` into the runs of `plan`, each to be taken by the worker that draws it.
fn split<'a, T>(items: &'a mut [T], plan: &[Range<usize>]) -> Vec<Mutex<Option<&'a mut [T]>>> {
    let mut rest = items;
    let mut slices = Vec::with_capacity(plan.len());
    for range in plan {
        let (head, tail) = std::mem::take(&mut rest).split_at_mut(range.len());
        slices.push(Mutex::new(Some(head)));
        rest = tail;
    }
    slices
}

/// [`pieces`] over items that `step` changes in place.
pub fn pieces_mut<T: Send, W: Send, E: Send>(items: &mut [T], cancel: Cancel<E>, init: impl Fn() -> W + Sync, step: impl Fn(&mut W, &mut T) -> Result<(), E> + Sync) -> Result<Vec<W>, E> {
    let plan = plan(items.len());
    let slices = split(items, &plan);
    drive(plan.len(), cancel, |run, k| {
        let slice = slices[k].lock().expect("run").take().expect("each run is taken once");
        let mut state = init();
        for item in slice {
            run.check()?;
            step(&mut state, item)?;
        }
        Ok(state)
    })
}

/// Items changed in place, with one state per worker (made by `init`) that lives for the whole run,
/// for work that gets quicker as a worker remembers what it has seen (a cache of block names). The
/// states come back in no particular order, so add them up in a way that does not depend on it
/// (counts, sets).
pub fn fold_mut<T: Send, W: Send, E: Send>(items: &mut [T], cancel: Cancel<E>, init: impl Fn() -> W + Sync, step: impl Fn(&mut W, &mut T) -> Result<(), E> + Sync) -> Result<Vec<W>, E> {
    let plan = plan(items.len());
    let slices = split(items, &plan);
    let run = Run::new(cancel);
    let workers = threads().min(plan.len()).max(1);
    let mut states: Vec<W> = Vec::with_capacity(workers);
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut state: Option<W> = None;
                    loop {
                        let k = run.next.fetch_add(1, Ordering::Relaxed);
                        let Some(slot) = slices.get(k) else { break };
                        let slice = slot.lock().expect("run").take().expect("each run is taken once");
                        let state = state.get_or_insert_with(&init);
                        for item in slice {
                            if run.check().is_err() {
                                return None;
                            }
                            if let Err(e) = step(state, item) {
                                run.fail(e);
                                return None;
                            }
                        }
                    }
                    state
                })
            })
            .collect();
        for h in handles {
            states.extend(h.join().expect("a worker"));
        }
    });
    run.finish()?;
    Ok(states)
}
/// `work` for each index of `0..count` on every core, its result handed to `sink` on the calling
/// thread in index order as soon as it and all before it are done. `work` returns `None` for an
/// index that has no result. Only a window of results is ever held, so a slow `sink` holds the
/// workers back rather than filling memory.
pub fn stream<R: Send, E: Send>(
    count: usize,
    cancel: Cancel<E>,
    work: impl Fn(usize) -> Result<Option<R>, E> + Sync,
    mut sink: impl FnMut(usize, R) -> Result<(), E>,
) -> Result<(), E> {
    let run = Run::new(cancel);
    let workers = threads().min(count).max(1);
    let window = (workers * 8).max(16);
    // How many indices the sink is done with, for the workers to keep within the window of it.
    let sunk = Mutex::new(0usize);
    let room = Condvar::new();
    let (send, receive) = channel::<(usize, Option<R>)>();
    let stop = |run: &Run<E>, e: E| {
        run.fail(e);
        let _held = sunk.lock().expect("sink position");
        room.notify_all();
    };
    std::thread::scope(|s| {
        for _ in 0..workers {
            let send = send.clone();
            let (run, sunk, room, work, stop) = (&run, &sunk, &room, &work, &stop);
            s.spawn(move || {
                loop {
                    let i = run.next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        return;
                    }
                    {
                        let mut at = sunk.lock().expect("sink position");
                        while i >= *at + window && !run.failed.load(Ordering::Acquire) {
                            at = room.wait(at).expect("sink position");
                        }
                    }
                    if run.check().is_err() {
                        // (A cancel is recorded by `check`; wake the others to see it.)
                        stop_wake(sunk, room);
                        return;
                    }
                    match work(i) {
                        Ok(result) => {
                            if send.send((i, result)).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            stop(run, e);
                            return;
                        }
                    }
                }
            });
        }
        drop(send);

        // Results arrive out of order; the sink gets them in order.
        let mut waiting: BTreeMap<usize, Option<R>> = BTreeMap::new();
        let mut next = 0;
        for (i, result) in receive {
            waiting.insert(i, result);
            let before = next;
            while let Some(result) = waiting.remove(&next) {
                if let Some(result) = result
                    && !run.failed.load(Ordering::Acquire)
                    && let Err(e) = sink(next, result)
                {
                    stop(&run, e);
                }
                next += 1;
            }
            if next != before {
                *sunk.lock().expect("sink position") = next;
                room.notify_all();
            }
        }
    });
    run.finish()
}

fn stop_wake(sunk: &Mutex<usize>, room: &Condvar) {
    let _held = sunk.lock().expect("sink position");
    room.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn map_keeps_the_order_of_the_items() {
        let items: Vec<usize> = (0..10_000).collect();
        let out = map(&items, &never::<String>, |&i| Ok::<_, String>(i * 2)).unwrap();
        assert_eq!(out, items.iter().map(|i| i * 2).collect::<Vec<_>>());
    }

    #[test]
    fn map_of_nothing_is_nothing() {
        let out = map(&[] as &[u8], &never::<()>, |_| Ok::<u8, ()>(1)).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn the_first_error_stops_the_run() {
        let items: Vec<usize> = (0..100_000).collect();
        let done = AtomicUsize::new(0);
        let err = map(&items, &never::<String>, |&i| {
            done.fetch_add(1, Ordering::Relaxed);
            if i == 5 { Err("boom".to_string()) } else { Ok(i) }
        })
        .unwrap_err();
        assert_eq!(err, "boom");
        assert!(done.load(Ordering::Relaxed) < items.len());
    }

    #[test]
    fn a_cancel_does_no_work() {
        let items: Vec<usize> = (0..1000).collect();
        let done = AtomicUsize::new(0);
        let stopped = || Some("stopped".to_string());
        let err = map(&items, &stopped, |&i| {
            done.fetch_add(1, Ordering::Relaxed);
            Ok::<_, String>(i)
        })
        .unwrap_err();
        assert_eq!(err, "stopped");
        assert_eq!(done.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn pieces_add_up_the_same_every_time() {
        let items: Vec<u64> = (0..50_000).collect();
        let states = pieces(&items, &never::<()>, Vec::new, |w: &mut Vec<u64>, &i| {
            w.push(i);
            Ok(())
        })
        .unwrap();
        let flat: Vec<u64> = states.into_iter().flatten().collect();
        assert_eq!(flat, items);
    }

    #[test]
    fn items_changed_in_place_are_all_changed_once() {
        let mut items: Vec<u32> = (0..20_000).collect();
        let states = pieces_mut(&mut items, &never::<()>, || 0u64, |n, x| {
            *x += 1;
            *n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(states.iter().sum::<u64>(), 20_000);
        assert!(items.iter().enumerate().all(|(i, &x)| x == i as u32 + 1));
    }

    #[test]
    fn a_worker_keeps_its_state_for_the_whole_run() {
        let mut items = vec![0u8; 50_000];
        let made = AtomicUsize::new(0);
        let states = fold_mut(&mut items, &never::<()>, || {
            made.fetch_add(1, Ordering::Relaxed);
            0u64
        }, |n, x| {
            *x = 1;
            *n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(states.iter().sum::<u64>(), 50_000);
        assert!(made.load(Ordering::Relaxed) <= threads());
        assert!(items.iter().all(|&x| x == 1));
    }

    #[test]
    fn uneven_work_is_shared_out() {
        // One slow item must not hold up a whole slice of the rest: they run on the other workers.
        let items: Vec<usize> = (0..64).collect();
        let started = std::time::Instant::now();
        map(&items, &never::<()>, |&i| {
            if i == 0 {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Ok::<_, ()>(i)
        })
        .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_millis(900));
    }

    #[test]
    fn a_stream_delivers_in_order_and_skips_nones() {
        let mut seen = Vec::new();
        stream(
            5000,
            &never::<()>,
            |i| Ok(if i % 7 == 0 { None } else { Some(i) }),
            |i, r| {
                assert_eq!(i, r);
                seen.push(r);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(seen, (0..5000).filter(|i| i % 7 != 0).collect::<Vec<_>>());
    }

    #[test]
    fn a_slow_sink_holds_the_workers_to_a_window() {
        let started = AtomicUsize::new(0);
        let delivered = AtomicUsize::new(0);
        let farthest = AtomicUsize::new(0);
        stream(
            400,
            &never::<()>,
            |i| {
                started.fetch_add(1, Ordering::Relaxed);
                farthest.fetch_max(started.load(Ordering::Relaxed) - delivered.load(Ordering::Relaxed), Ordering::Relaxed);
                Ok(Some(i))
            },
            |_, _| {
                std::thread::sleep(std::time::Duration::from_micros(200));
                delivered.fetch_add(1, Ordering::Relaxed);
                Ok(())
            },
        )
        .unwrap();
        assert!(farthest.load(Ordering::Relaxed) <= threads() * 8 + 16 + threads());
    }

    #[test]
    fn a_sink_error_stops_the_stream() {
        let err = stream(100_000, &never::<String>, |i| Ok(Some(i)), |i, _| if i == 3 { Err("full".to_string()) } else { Ok(()) }).unwrap_err();
        assert_eq!(err, "full");
    }

    #[test]
    fn a_stream_with_an_early_error_in_work_ends() {
        let err = stream(100_000, &never::<String>, |i| if i == 10 { Err("bad".to_string()) } else { Ok(Some(i)) }, |_, _| Ok(())).unwrap_err();
        assert_eq!(err, "bad");
    }

    #[test]
    fn a_cancelled_stream_ends() {
        let stopped = || Some("stopped".to_string());
        let err = stream(1000, &stopped, |i| Ok(Some(i)), |_, _| Ok(())).unwrap_err();
        assert_eq!(err, "stopped");
    }
}
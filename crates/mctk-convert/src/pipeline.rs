//! A chunk's life, in stages, run on every core.
//!
//! The converter converts a world by taking every chunk through a series of small steps: Load,
//! Parse, Prepare, Light, Render, Convert and Clean. A [`ChunkStages`] implementation supplies the
//! work of each step and [`run_pipeline_into`] runs the chunks on every core through [`mctk_par`],
//! the same scheduler every other conversion uses: each core takes the next chunk and takes it
//! through all its steps, so nothing waits in a queue between steps. Steps a converter has no use
//! for keep their default no-op.

use std::sync::atomic::Ordering;

use crate::Error;
use crate::options::Progress;

/// What a stage tells the scheduler about its chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Go on with the next stage.
    Continue,
    /// The chunk cannot be converted: count it as invalid and skip to the clean-up.
    Invalid,
    /// The chunk is deliberately left out (not counted as invalid): skip to the clean-up.
    Skip,
}

/// The per-stage work of one conversion. `index` identifies the chunk (0-based, in the
/// order the caller listed them); `slot` carries the chunk's data from stage to stage.
pub trait ChunkStages: Sync {
    /// Working data of one chunk, empty until `load` fills it.
    type Slot: Default + Send;
    /// What a finished chunk produces.
    type Output: Send;

    fn load(&self, _index: usize, _slot: &mut Self::Slot) -> Result<Flow, Error> {
        Ok(Flow::Continue)
    }
    fn parse(&self, _index: usize, _slot: &mut Self::Slot) -> Result<Flow, Error> {
        Ok(Flow::Continue)
    }
    fn prepare(&self, _index: usize, _slot: &mut Self::Slot) -> Result<Flow, Error> {
        Ok(Flow::Continue)
    }
    fn light(&self, _index: usize, _slot: &mut Self::Slot) -> Result<Flow, Error> {
        Ok(Flow::Continue)
    }
    fn render(&self, _index: usize, _slot: &mut Self::Slot) -> Result<Flow, Error> {
        Ok(Flow::Continue)
    }
    fn convert(&self, index: usize, slot: &mut Self::Slot) -> Result<Flow, Error>;
    /// Drops the slot's data and returns the chunk's result, if it has one (an invalid
    /// chunk, or one the converter chose to leave out, returns `None`).
    fn clean(&self, index: usize, slot: &mut Self::Slot) -> Option<Self::Output>;
}

/// The error of a conversion the user stopped.
pub fn stopped(progress: &Progress) -> Option<Error> {
    progress.is_cancelled().then(|| Error::Invalid("conversion stopped".into()))
}

/// One chunk through all its stages.
fn through<S: ChunkStages>(stages: &S, index: usize, progress: &Progress) -> Result<Option<S::Output>, Error> {
    let mut slot = S::Slot::default();
    type Step<S> = fn(&S, usize, &mut <S as ChunkStages>::Slot) -> Result<Flow, Error>;
    let steps: [Step<S>; 6] = [S::load, S::parse, S::prepare, S::light, S::render, S::convert];
    for step in steps {
        match step(stages, index, &mut slot)? {
            Flow::Continue => {}
            Flow::Invalid => {
                progress.invalid_chunks.fetch_add(1, Ordering::Relaxed);
                break;
            }
            Flow::Skip => break,
        }
    }
    Ok(stages.clean(index, &mut slot))
}

/// Runs every chunk (`0..count`) through the stages on every core and returns the results in
/// chunk order. Stops early on the first error or when `progress` is cancelled.
pub fn run_pipeline<S: ChunkStages>(stages: &S, count: usize, progress: &Progress) -> Result<Vec<Option<S::Output>>, Error> {
    let mut results: Vec<Option<S::Output>> = (0..count).map(|_| None).collect();
    run_pipeline_into(stages, count, progress, |index, output| {
        results[index] = Some(output);
        Ok(())
    })?;
    Ok(results)
}

/// [`run_pipeline`] that hands each result to `sink` on the calling thread as soon as it and
/// all chunks before it are done, so finished chunks need not be kept.
pub fn run_pipeline_into<S: ChunkStages>(
    stages: &S,
    count: usize,
    progress: &Progress,
    sink: impl FnMut(usize, S::Output) -> Result<(), Error>,
) -> Result<(), Error> {
    mctk_par::stream(count, &|| stopped(progress), |index| through(stages, index, progress), sink)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Stage {
        Load,
        Parse,
        Convert,
    }

    /// Records each chunk's stage trail; chunk 3 is invalid; Light/Render left at default.
    struct Trail {
        parsed: AtomicUsize,
        fail_at: Option<usize>,
    }

    impl ChunkStages for Trail {
        type Slot = Vec<Stage>;
        type Output = Vec<Stage>;

        fn load(&self, _: usize, s: &mut Vec<Stage>) -> Result<Flow, Error> {
            s.push(Stage::Load);
            Ok(Flow::Continue)
        }
        fn parse(&self, i: usize, s: &mut Vec<Stage>) -> Result<Flow, Error> {
            self.parsed.fetch_add(1, Ordering::Relaxed);
            if self.fail_at == Some(i) {
                return Err(Error::Invalid("boom".into()));
            }
            s.push(Stage::Parse);
            Ok(if i == 3 { Flow::Invalid } else { Flow::Continue })
        }
        fn convert(&self, _: usize, s: &mut Vec<Stage>) -> Result<Flow, Error> {
            s.push(Stage::Convert);
            Ok(Flow::Continue)
        }
        fn clean(&self, _: usize, s: &mut Vec<Stage>) -> Option<Vec<Stage>> {
            let trail = std::mem::take(s);
            (trail.last() == Some(&Stage::Convert)).then_some(trail)
        }
    }

    #[test]
    fn stages_run_in_order_and_results_keep_chunk_order() {
        let t = Trail {
            parsed: AtomicUsize::new(0),
            fail_at: None,
        };
        let progress = Progress::default();
        let out = run_pipeline(&t, 40, &progress).unwrap();
        assert_eq!(out.len(), 40);
        for (i, r) in out.iter().enumerate() {
            if i == 3 {
                assert!(r.is_none());
            } else {
                assert_eq!(
                    r.as_deref(),
                    Some(&[Stage::Load, Stage::Parse, Stage::Convert][..])
                );
            }
        }
        assert_eq!(progress.invalid_chunks.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn first_error_stops_the_run() {
        let t = Trail {
            parsed: AtomicUsize::new(0),
            fail_at: Some(5),
        };
        let err = run_pipeline(&t, 1000, &Progress::default()).unwrap_err();
        assert!(err.to_string().contains("boom"));
        assert!(t.parsed.load(Ordering::Relaxed) < 1000);
    }

    #[test]
    fn cancelling_before_the_run_does_no_work() {
        let t = Trail {
            parsed: AtomicUsize::new(0),
            fail_at: None,
        };
        let progress = Progress::default();
        progress.cancel();
        let err = run_pipeline(&t, 100, &progress).unwrap_err();
        assert!(err.to_string().contains("conversion stopped"));
        assert_eq!(t.parsed.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn empty_input_is_fine() {
        let t = Trail {
            parsed: AtomicUsize::new(0),
            fail_at: None,
        };
        assert!(run_pipeline(&t, 0, &Progress::default()).unwrap().is_empty());
    }
}

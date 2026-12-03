//! Per-second averages of the encoder's stages, for the dev log.

use std::time::{Duration, Instant};

#[derive(Default)]
pub struct StageClock {
    pub gpu_us: u64,
    pub need_input_us: u64,
    pub submit_us: u64,
    output_us: u64,
    output_max_us: u64,
    frames: u64,
    since: Option<Instant>,
}

impl StageClock {
    pub fn new() -> Self {
        Self { since: Some(Instant::now()), ..Self::default() }
    }

    /// One finished frame: `took` runs from ProcessInput to the whole access unit.
    pub fn note_output(&mut self, took: Duration) {
        let us = took.as_micros() as u64;
        self.output_us += us;
        self.output_max_us = self.output_max_us.max(us);
        self.frames += 1;
        if self.since.is_some_and(|since| since.elapsed() >= Duration::from_secs(1)) {
            let n = self.frames.max(1);
            let per = |us: u64| (us / n).min(u64::from(u32::MAX)) as u32;
            let stages = crate::linkstats::EncodeStages {
                gpu_prep_us: per(self.gpu_us),
                need_input_us: per(self.need_input_us),
                submit_us: per(self.submit_us),
                output_us: per(self.output_us),
                output_max_us: self.output_max_us.min(u64::from(u32::MAX)) as u32,
            };
            crate::linkstats::note_stages(stages);
            crate::devlog::action(format!(
                "encode stages us gpu_prep={} need_input={} submit={} output={} output_max={}",
                stages.gpu_prep_us, stages.need_input_us, stages.submit_us, stages.output_us, stages.output_max_us
            ));
            *self = Self::new();
        }
    }
}

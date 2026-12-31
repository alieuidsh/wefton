//! Keeps a correction of the wall clock, or a sleep, from reading as idleness.
//! Rows carry wall-clock times; the runner that reads them round after round
//! sees when the wall clock ran ahead of the time it was awake, and takes that
//! out of the age of everything written before.

/// Smaller differences are not told apart from a slow round.
const JUMP_MS: u64 = 60_000;
const KEPT: usize = 64;

#[derive(Default)]
pub(super) struct ClockJumps {
    /// Wall and awake time of the last look.
    last: Option<(u64, u64)>,
    /// (wall time after the jump, its size)
    jumps: Vec<(u64, u64)>,
}

impl ClockJumps {
    /// The age in milliseconds of what was written at `then`, seen at wall time
    /// `now` and awake time `awake`. A clock set back gives a smaller age.
    pub(super) fn age(&mut self, then: u64, now: u64, awake: u64) -> u64 {
        if let Some((wall, before)) = self.last {
            let jump = now
                .saturating_sub(wall)
                .saturating_sub(awake.saturating_sub(before));
            if jump > JUMP_MS {
                if self.jumps.len() == KEPT {
                    self.jumps.remove(0);
                }
                self.jumps.push((now, jump));
            }
        }
        self.last = Some((now, awake));
        let jumped = self
            .jumps
            .iter()
            .filter(|(after, size)| then <= after.saturating_sub(*size))
            .fold(0_u64, |sum, (_, size)| sum.saturating_add(*size));
        now.saturating_sub(then).saturating_sub(jumped)
    }
}

#[cfg(test)]
mod tests {
    use super::ClockJumps;

    const START: u64 = 1_800_000_000_000;
    const HOUR: u64 = 3_600_000;

    /// What was written one second before a step, looked at one second after.
    fn age_across(step: i64) -> u64 {
        let mut jumps = ClockJumps::default();
        assert_eq!(jumps.age(START, START + 1_000, 1_000), 1_000);
        let now = (START + 2_000).checked_add_signed(step).unwrap();
        jumps.age(START, now, 2_000)
    }

    #[test]
    fn a_clock_step_does_not_make_anything_look_idle() {
        assert_eq!(age_across(3_000), 5_000);
        assert_eq!(age_across(-3_000), 0);
        assert_eq!(age_across(8 * HOUR as i64), 2_000);
        assert_eq!(age_across(-8 * HOUR as i64), 0);
    }

    #[test]
    fn what_is_written_after_a_jump_ages_as_usual() {
        let mut jumps = ClockJumps::default();
        jumps.age(START, START, 0);
        let after = START + 8 * HOUR;
        jumps.age(START, after, 1_000);
        assert_eq!(jumps.age(after, after + 90_000, 91_000), 90_000);
    }
}

use std::collections::BTreeMap;
use std::time::Duration;

pub const WRITER_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const FREE_FLOOR_BYTES: u64 = 20 * 1024 * 1024 * 1024;
pub const CLONE_DEADLINE: Duration = Duration::from_secs(120);
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug)]
pub struct VolumeSample {
    pub volume: u64,
    pub allocated: u64,
    pub free: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetStop {
    Coverage,
    Accounting,
    Headroom,
    Allowance,
    Deadline,
}

pub struct WriterDiskBudget {
    peaks: BTreeMap<u64, u64>,
    last_sample: Option<Duration>,
    stop: Option<BudgetStop>,
}

impl WriterDiskBudget {
    pub fn new(volumes: &[u64]) -> Result<Self, BudgetStop> {
        let peaks: BTreeMap<_, _> = volumes.iter().map(|id| (*id, 0)).collect();
        if peaks.is_empty() || peaks.len() != volumes.len() {
            return Err(BudgetStop::Coverage);
        }
        Ok(Self {
            peaks,
            last_sample: None,
            stop: None,
        })
    }

    pub fn record(
        &mut self,
        elapsed: Duration,
        samples: &[VolumeSample],
    ) -> Result<u64, BudgetStop> {
        if let Some(stop) = self.stop {
            return Err(stop);
        }
        let result = self.record_checked(elapsed, samples);
        if let Err(stop) = result {
            self.stop = Some(stop);
        }
        result
    }

    fn record_checked(
        &mut self,
        elapsed: Duration,
        samples: &[VolumeSample],
    ) -> Result<u64, BudgetStop> {
        if elapsed >= CLONE_DEADLINE {
            return Err(BudgetStop::Deadline);
        }
        if self.last_sample.is_some_and(|last| elapsed < last) {
            return Err(BudgetStop::Accounting);
        }
        let present: BTreeMap<_, _> = samples.iter().map(|s| (s.volume, s)).collect();
        if present.len() != samples.len() || !present.keys().eq(self.peaks.keys()) {
            return Err(BudgetStop::Coverage);
        }
        for (id, peak) in &mut self.peaks {
            *peak = (*peak).max(present[id].allocated);
        }
        let charged = self
            .peaks
            .values()
            .try_fold(0_u64, |sum, n| sum.checked_add(*n))
            .ok_or(BudgetStop::Accounting)?;
        let remaining = WRITER_BYTES
            .checked_sub(charged)
            .ok_or(BudgetStop::Allowance)?;
        if samples
            .iter()
            .any(|sample| sample.free < FREE_FLOOR_BYTES + remaining)
        {
            return Err(BudgetStop::Headroom);
        }
        self.last_sample = Some(elapsed);
        Ok(charged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(volume: u64, allocated: u64) -> VolumeSample {
        VolumeSample {
            volume,
            allocated,
            free: FREE_FLOOR_BYTES + WRITER_BYTES,
        }
    }

    #[test]
    fn initial_clone_bytes_and_all_volumes_are_charged() {
        let mut budget = WriterDiskBudget::new(&[2, 3]).unwrap();
        assert_eq!(
            budget.record(Duration::ZERO, &[disk(2, 2), disk(3, 3)]),
            Ok(5)
        );
        assert_eq!(
            budget.record(SAMPLE_INTERVAL, &[disk(2, 0), disk(3, WRITER_BYTES - 1)]),
            Err(BudgetStop::Allowance)
        );
        assert_eq!(
            budget.record(SAMPLE_INTERVAL, &[disk(2, 0), disk(3, 0)]),
            Err(BudgetStop::Allowance)
        );
    }

    #[test]
    fn clone_preflight_refuses_incomplete_samples_and_low_free_space() {
        let mut budget = WriterDiskBudget::new(&[2, 3]).unwrap();
        assert_eq!(
            budget.record(Duration::ZERO, &[disk(2, 0), disk(2, 0)]),
            Err(BudgetStop::Coverage)
        );
        let mut budget = WriterDiskBudget::new(&[2, 3]).unwrap();
        let low = VolumeSample {
            free: FREE_FLOOR_BYTES + WRITER_BYTES - 1,
            ..disk(3, 0)
        };
        assert_eq!(
            budget.record(Duration::ZERO, &[disk(2, 0), low]),
            Err(BudgetStop::Headroom)
        );
        let mut budget = WriterDiskBudget::new(&[2]).unwrap();
        assert_eq!(
            budget.record(CLONE_DEADLINE, &[disk(2, 0)]),
            Err(BudgetStop::Deadline)
        );
    }
}

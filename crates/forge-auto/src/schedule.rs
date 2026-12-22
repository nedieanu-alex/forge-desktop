use forge_core::UnixMs;

use crate::model::Schedule;

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
const EPOCH_WEEKDAY_FROM_MONDAY: i64 = 3;

pub const DAY_NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

impl Schedule {
    pub fn next_after(&self, now: UnixMs, offset: time::UtcOffset) -> UnixMs {
        let offset_ms = i64::from(offset.whole_seconds()) * 1_000;
        let local = now.saturating_add(offset_ms);
        if let Some(every) = self.every {
            let step = i64::try_from(every.as_millis()).unwrap_or(i64::MAX);
            if step <= 0 {
                return UnixMs::MAX;
            }
            let next_local = local
                .div_euclid(step)
                .saturating_add(1)
                .saturating_mul(step);
            return next_local.saturating_sub(offset_ms);
        }
        let Some((hour, minute)) = self.at else {
            return UnixMs::MAX;
        };
        let at_ms = (i64::from(hour) * 60 + i64::from(minute)) * MINUTE_MS;
        let day = local.div_euclid(DAY_MS);
        for ahead in 0..=7 {
            let candidate = (day + ahead).saturating_mul(DAY_MS).saturating_add(at_ms);
            let weekday = (day + ahead + EPOCH_WEEKDAY_FROM_MONDAY).rem_euclid(7);
            let weekday = u8::try_from(weekday).unwrap_or(7);
            if candidate > local && self.on_day(weekday) {
                return candidate.saturating_sub(offset_ms);
            }
        }
        UnixMs::MAX
    }

    pub fn next_here(&self, now: UnixMs) -> UnixMs {
        self.next_after(now, local_offset().unwrap_or(time::UtcOffset::UTC))
    }
}

pub fn local_offset() -> Option<time::UtcOffset> {
    time::UtcOffset::current_local_offset().ok()
}

pub fn day_bit(name: &str) -> Option<u8> {
    DAY_NAMES
        .iter()
        .position(|day| *day == name)
        .and_then(|index| u8::try_from(index).ok())
        .map(|index| 1 << index)
}

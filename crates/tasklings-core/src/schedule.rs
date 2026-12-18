//! Schedules: when an automated taskling is due, in local civil time.
//!
//! The binary turns the clock and the time zone into a local day and minute
//! (so a daylight-saving change can't move a slot); this module only counts
//! days. A schedule is a time of day on some weekdays: no cron syntax.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

const WEEK: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

/// A local calendar day, as days since 1970-01-01.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Day(pub i32);

impl Day {
    pub fn weekday(self) -> Weekday {
        // 1970-01-01 was a Thursday.
        WEEK[(self.0 + 3).rem_euclid(7) as usize]
    }
}

/// A time of day on some weekdays, local time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    /// `HH:MM`, 24-hour.
    pub at: String,
    pub days: Vec<Weekday>,
}

/// One firing of a schedule: a day and a minute of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Slot {
    pub day: Day,
    /// Minutes after local midnight.
    pub minute: u16,
}

/// One run at a set local date and time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Once {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// `HH:MM`, 24-hour.
    pub at: String,
}

impl Once {
    /// Its slot, if the date and time are real ones.
    pub fn slot(&self) -> Option<Slot> {
        Some(Slot {
            day: day_of(&self.date)?,
            minute: minute_of(&self.at)?,
        })
    }
}

/// `YYYY-MM-DD` as a day, if it's a real date.
pub fn day_of(date: &str) -> Option<Day> {
    let mut parts = date.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let (y, m, d): (i32, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&m) || d == 0 || d > month_days[m as usize - 1] {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm), with March as
    // the year's first month so the leap day comes last.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400) as u32;
    let day_of_year = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(Day(era * 146_097 + day_of_era as i32 - 719_468))
}

/// What's wrong with a schedule, if anything.
pub fn problems(schedule: &Schedule) -> Vec<String> {
    let mut found = Vec::new();
    if minute_of(&schedule.at).is_none() {
        found.push(format!("`at` is {:?}; it's a time like 09:30", schedule.at));
    }
    if schedule.days.is_empty() {
        found.push("pick at least one day".to_owned());
    }
    found
}

/// `HH:MM` as minutes after midnight.
pub fn minute_of(at: &str) -> Option<u16> {
    let (h, m) = at.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// The slot due now, if any: the latest one at or before `now` that comes
/// after `last` (the last slot fired or skipped). However long the machine
/// was asleep or Tasklings closed, that's one slot: missed runs are caught
/// up once, not one by one.
pub fn due(schedule: &Schedule, now: Slot, last: Option<Slot>) -> Option<Slot> {
    let at = minute_of(&schedule.at)?;
    // Back as far as the same weekday last week: a weekly slot missed by a
    // whole week is still caught up.
    let latest = (0..=7).find_map(|back| {
        let day = Day(now.day.0 - back);
        let today_but_later = back == 0 && at > now.minute;
        (schedule.days.contains(&day.weekday()) && !today_but_later)
            .then_some(Slot { day, minute: at })
    })?;
    match last {
        Some(last) if last >= latest => None,
        _ => Some(latest),
    }
}

#[cfg(test)]
mod tests {
    use super::{Day, Once, Schedule, Slot, Weekday, day_of, due, minute_of, problems};

    // 2026-11-16, a Monday, is day 20773.
    const MON: i32 = 20773;

    fn weekdays_at(at: &str) -> Schedule {
        Schedule {
            at: at.into(),
            days: vec![
                Weekday::Mon,
                Weekday::Tue,
                Weekday::Wed,
                Weekday::Thu,
                Weekday::Fri,
            ],
        }
    }

    fn slot(day: i32, h: u16, m: u16) -> Slot {
        Slot {
            day: Day(day),
            minute: h * 60 + m,
        }
    }

    #[test]
    fn days_know_their_weekday() {
        assert_eq!(Day(0).weekday(), Weekday::Thu);
        assert_eq!(Day(MON).weekday(), Weekday::Mon);
        assert_eq!(Day(MON + 5).weekday(), Weekday::Sat);
        assert_eq!(Day(-1).weekday(), Weekday::Wed);
    }

    #[test]
    fn dates_are_days() {
        assert_eq!(day_of("1970-01-01"), Some(Day(0)));
        assert_eq!(day_of("2026-11-16"), Some(Day(MON)));
        assert_eq!(
            day_of("2028-02-29").map(|d| d.0 - day_of("2028-02-28").unwrap().0),
            Some(1)
        );
        assert_eq!(
            day_of("2000-03-01").unwrap().0 - day_of("2000-02-28").unwrap().0,
            2
        );
        assert_eq!(day_of("1969-12-31"), Some(Day(-1)));
        for bad in [
            "2026-02-29",
            "2100-02-29",
            "2026-13-01",
            "2026-04-31",
            "2026-1-01",
            "26-01-01",
            "2026-01-01-1",
            "soon",
        ] {
            assert_eq!(day_of(bad), None, "{bad}");
        }
        let once = Once {
            date: "2026-11-16".into(),
            at: "07:30".into(),
        };
        assert_eq!(once.slot(), Some(slot(MON, 7, 30)));
        assert_eq!(
            Once {
                date: "2026-11-16".into(),
                at: "7:30".into()
            }
            .slot(),
            None
        );
    }

    #[test]
    fn times_and_problems() {
        assert_eq!(minute_of("09:30"), Some(570));
        assert_eq!(minute_of("9:30"), None);
        assert_eq!(minute_of("24:00"), None);
        assert!(problems(&weekdays_at("09:00")).is_empty());
        assert_eq!(
            problems(&Schedule {
                at: "nine".into(),
                days: vec![]
            })
            .len(),
            2
        );
    }

    #[test]
    fn a_slot_is_due_once_at_or_after_its_time() {
        let s = weekdays_at("09:00");
        assert_eq!(
            due(&s, slot(MON, 8, 59), None),
            Some(slot(MON - 3, 9, 0)),
            "Friday's, before Monday's time"
        );
        assert_eq!(due(&s, slot(MON, 9, 0), None), Some(slot(MON, 9, 0)));
        assert_eq!(
            due(&s, slot(MON, 9, 1), Some(slot(MON, 9, 0))),
            None,
            "already fired"
        );
        assert_eq!(
            due(&s, slot(MON + 1, 9, 0), Some(slot(MON, 9, 0))),
            Some(slot(MON + 1, 9, 0))
        );
    }

    #[test]
    fn missed_slots_are_caught_up_once_and_weekends_are_skipped() {
        let s = weekdays_at("09:00");
        // Closed from Monday 9:00 to Thursday noon: Thursday's slot, once.
        assert_eq!(
            due(&s, slot(MON + 3, 12, 0), Some(slot(MON, 9, 0))),
            Some(slot(MON + 3, 9, 0))
        );
        // A Mondays-only schedule, reopened Monday 8:00 with last Monday's
        // slot unhandled: last Monday's, a week back.
        let mondays = Schedule {
            at: "09:00".into(),
            days: vec![Weekday::Mon],
        };
        assert_eq!(
            due(&mondays, slot(MON + 7, 8, 0), Some(slot(MON - 7, 9, 0))),
            Some(slot(MON, 9, 0))
        );
        // Saturday noon, last fired Friday: nothing on the weekend.
        assert_eq!(
            due(&s, slot(MON + 5, 12, 0), Some(slot(MON + 4, 9, 0))),
            None
        );
    }
}

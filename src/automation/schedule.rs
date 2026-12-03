//! When an automation is due: calendar math, the schedule forms (daily, weekdays, every N minutes, 5-field cron),
//! and the planner that turns definitions, what each one remembers and the time into the runs to start now.
//!
//! Everything here is a pure function of its arguments: the clock is the `now` passed in and the local calendar the
//! `civil` function passed in, so tests run on a fake clock.

use super::{Automation, Event, When};
use std::collections::{BTreeMap, VecDeque};

/// A minute on the local calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i32,
    /// 1-12.
    pub month: u32,
    /// 1-31.
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    /// 0 is Sunday.
    pub weekday: u32,
}

impl Civil {
    /// `YYYY-MM-DD`.
    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// `t` on this computer's calendar (its time zone, daylight saving included).
pub fn local(t: i64) -> Civil {
    crate::platform::broken_down(t, true).map_or_else(|| utc(t), |tm| Civil {
        year: tm.year + 1900,
        month: (tm.mon + 1) as u32,
        day: tm.mday as u32,
        hour: tm.hour as u32,
        minute: tm.min as u32,
        weekday: tm.wday as u32,
    })
}

/// `t` on the UTC calendar, without the C library (tests, and the fallback of [`local`]).
pub fn utc(t: i64) -> Civil {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Civil { year, month, day, hour: (secs / 3600) as u32, minute: (secs % 3600 / 60) as u32, weekday: (days + 4).rem_euclid(7) as u32 }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01.
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + i64::from(month <= 2)) as i32, month, day)
}

/// `YYYY-MM-DD` as days since 1970-01-01.
pub fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.trim().splitn(3, '-');
    let (y, m, d) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let valid = text.trim().len() == 10 && (1..=12).contains(&m) && (1..=31).contains(&d);
    let days = days_from_civil(y, m, d);
    (valid && civil_from_days(days) == (y, m, d)).then_some(days)
}

/// Days since 1970-01-01 as `YYYY-MM-DD`.
pub fn format_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `HH:MM` as (hour, minute).
pub fn parse_hhmm(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && text.trim().len() <= 5).then_some((h, m))
}

// ---- Cron ------------------------------------------------------------------------------------------------------

/// A 5-field cron expression: minute, hour, day of month, month, day of week (0 or 7 is Sunday). Each field is
/// `*`, a number, a range `a-b`, a step `*/n` or `a-b/n`, or a comma-separated list of those. As in cron, when both
/// day fields are restricted a day matching either one counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    any_day: bool,
    any_weekday: bool,
}

fn field(text: &str, min: u32, max: u32) -> Result<(u64, bool), String> {
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(|| format!("{part:?}: the step must be a number above 0"))?),
            None => (part, 1),
        };
        let (from, to) = match range {
            "*" => (min, max),
            _ => {
                let number = |s: &str| s.parse::<u32>().ok().filter(|n| (min..=max).contains(n)).ok_or_else(|| format!("{s:?} is not a number from {min} to {max}"));
                match range.split_once('-') {
                    Some((a, b)) => (number(a)?, number(b)?),
                    None if part.contains('/') => (number(range)?, max),
                    None => (number(range)?, number(range)?),
                }
            }
        };
        if from > to {
            return Err(format!("{range:?} runs backwards"));
        }
        bits |= (from..=to).step_by(step as usize).fold(0u64, |acc, n| acc | 1 << n);
    }
    Ok((bits, text == "*"))
}

impl Cron {
    pub fn parse(text: &str) -> Result<Cron, String> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(format!("A cron expression has 5 fields (minute hour day month weekday), not {}: {text:?}", fields.len()));
        };
        let (minutes, _) = field(minute, 0, 59)?;
        let (hours, _) = field(hour, 0, 23)?;
        let (days, any_day) = field(day, 1, 31)?;
        let (months, _) = field(month, 1, 12)?;
        let (mut weekdays, any_weekday) = field(weekday, 0, 7)?;
        if weekdays & (1 << 7) != 0 {
            weekdays |= 1;
        }
        Ok(Cron { minutes, hours, days, months, weekdays, any_day, any_weekday })
    }

    pub fn matches(&self, at: &Civil) -> bool {
        let bit = |set: u64, n: u32| set & (1 << n) != 0;
        let day = bit(self.days, at.day);
        let weekday = bit(self.weekdays, at.weekday);
        let day_ok = match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (true, false) => weekday,
            (false, true) => day,
            (false, false) => day || weekday,
        };
        bit(self.minutes, at.minute) && bit(self.hours, at.hour) && bit(self.months, at.month) && day_ok
    }
}

// ---- Slots -----------------------------------------------------------------------------------------------------

impl When {
    /// Whether the minute starting at `t` (a multiple of 60) is one of this schedule's; always `false` for a trigger.
    pub fn slot_at(&self, t: i64, civil: &dyn Fn(i64) -> Civil) -> bool {
        match self {
            When::Daily { at } | When::Weekdays { at } => {
                let Some((h, m)) = parse_hhmm(at) else { return false };
                let c = civil(t);
                c.hour == h && c.minute == m && (matches!(self, When::Daily { .. }) || (1..=5).contains(&c.weekday))
            }
            When::Every { minutes } => *minutes > 0 && (t / 60).rem_euclid(i64::from(*minutes)) == 0,
            When::Cron { expr } => Cron::parse(expr).is_ok_and(|cron| cron.matches(&civil(t))),
            _ => false,
        }
    }
}

/// How far back a run missed while the app was closed is looked for.
pub const LOOK_BACK: i64 = 35 * 86_400;
/// How far ahead the next run is looked for.
pub const LOOK_AHEAD: i64 = 400 * 86_400;

/// The latest of `def`'s schedule minutes after `since` and at or before `now`.
pub fn latest_slot(whens: &[When], since: i64, now: i64, civil: &dyn Fn(i64) -> Civil) -> Option<i64> {
    let schedules: Vec<&When> = whens.iter().filter(|w| w.is_schedule()).collect();
    if schedules.is_empty() {
        return None;
    }
    let start = since.max(now - LOOK_BACK);
    let mut t = now - now.rem_euclid(60);
    while t > start {
        if schedules.iter().any(|w| w.slot_at(t, civil)) {
            return Some(t);
        }
        t -= 60;
    }
    None
}

/// The first of the schedule minutes after `now`, within [`LOOK_AHEAD`].
pub fn next_slot(whens: &[When], now: i64, civil: &dyn Fn(i64) -> Civil) -> Option<i64> {
    let schedules: Vec<&When> = whens.iter().filter(|w| w.is_schedule()).collect();
    if schedules.is_empty() {
        return None;
    }
    // A fixed-interval schedule answers without walking the minutes.
    let every = schedules.iter().filter_map(|w| match w {
        When::Every { minutes } if *minutes > 0 => {
            let step = i64::from(*minutes) * 60;
            Some((now.div_euclid(step) + 1) * step)
        }
        _ => None,
    });
    let first_every = every.min();
    let mut t = now - now.rem_euclid(60) + 60;
    let end = first_every.unwrap_or(now + LOOK_AHEAD).min(now + LOOK_AHEAD);
    while t < end {
        if schedules.iter().any(|w| !matches!(w, When::Every { .. }) && w.slot_at(t, civil)) {
            return Some(t);
        }
        t += 60;
    }
    first_every
}

// ---- The planner -----------------------------------------------------------------------------------------------

/// What the scheduler remembers about one automation between ticks (`<home>/automations/state.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Memory {
    /// Schedule minutes up to here have been dealt with; `None` before the first look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<i64>,
    /// What each trigger has already seen, by the trigger as written (`When`'s text).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Events waiting for a run (another run is still going); oldest first.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub pending: VecDeque<Event>,
}

/// At most this many events wait per automation; more are dropped and recorded as skipped.
pub const MAX_PENDING: usize = 20;

/// How many of an automation's runs are going now and how many started today.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    pub active: u32,
    pub today: u32,
}

/// What the planner decided for one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Run { id: String, event: Event },
    Skip { id: String, event: Event, reason: String },
}

/// One tick: for every automation, its schedule minutes since the last tick and the trigger events in `fired`
/// join its waiting events; then the oldest waiting event runs if fewer than its maximum are going and today's cap
/// is not reached. A schedule missed while BC Agents was closed runs once (the latest missed minute). An automation
/// seen for the first time starts counting now; a disabled one forgets what waits. `memory` is updated in place.
pub fn plan(
    defs: &[Automation],
    memory: &mut BTreeMap<String, Memory>,
    mut fired: BTreeMap<String, Vec<Event>>,
    load: &dyn Fn(&str) -> Load,
    now: i64,
    civil: &dyn Fn(i64) -> Civil,
) -> Vec<Decision> {
    let mut decisions = Vec::new();
    memory.retain(|id, _| defs.iter().any(|d| &d.id == id));
    for def in defs {
        let mem = memory.entry(def.id.clone()).or_default();
        let since = mem.checked.replace(now);
        if !def.enabled {
            mem.pending.clear();
            continue;
        }
        if let Some(since) = since
            && let Some(slot) = latest_slot(&def.when, since, now, civil)
            && !mem.pending.iter().any(|e| e.key.starts_with("schedule:"))
        {
            let c = civil(slot);
            let summary = if now - slot > 180 {
                format!("Scheduled for {} {:02}:{:02}, missed while BC Agents was closed", c.date(), c.hour, c.minute)
            } else {
                format!("Scheduled for {:02}:{:02}", c.hour, c.minute)
            };
            mem.pending.push_back(Event { key: format!("schedule:{slot}"), summary, detail: String::new(), at: now });
        }
        for event in fired.remove(&def.id).unwrap_or_default() {
            if mem.pending.len() >= MAX_PENDING {
                decisions.push(Decision::Skip { id: def.id.clone(), event, reason: format!("{MAX_PENDING} events were already waiting") });
            } else {
                mem.pending.push_back(event);
            }
        }
        if mem.pending.is_empty() {
            continue;
        }
        let Load { active, today } = load(&def.id);
        if today >= def.daily_cap {
            let reason = format!("today's cap of {} runs is reached", def.daily_cap);
            decisions.extend(mem.pending.drain(..).map(|event| Decision::Skip { id: def.id.clone(), event, reason: reason.clone() }));
        } else if active < def.max_running.max(1)
            && let Some(event) = mem.pending.pop_front()
        {
            decisions.push(Decision::Run { id: def.id.clone(), event });
        }
    }
    decisions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{Action, Automation};

    /// 2026-12-03 (a Thursday) at `hh:mm` UTC.
    fn at(hh: i64, mm: i64) -> i64 {
        days_from_civil(2026, 12, 3) * 86_400 + hh * 3600 + mm * 60
    }

    fn def(id: &str, when: Vec<When>) -> Automation {
        Automation {
            id: id.into(),
            name: id.into(),
            when,
            prompt: "Do it".into(),
            action: Action::Command { args: vec!["status".into()] },
            ..Automation::default()
        }
    }

    fn idle(_: &str) -> Load {
        Load::default()
    }

    #[test]
    fn calendar_math_round_trips_and_knows_weekdays() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(format_date(parse_date("2026-12-03").unwrap()), "2026-12-03");
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("2026-2-3"), None);
        let thursday = utc(at(9, 10));
        assert_eq!((thursday.weekday, thursday.hour, thursday.minute, thursday.date()), (4, 9, 10, "2026-12-03".to_string()));
        assert_eq!(parse_hhmm("09:10"), Some((9, 10)));
        assert_eq!(parse_hhmm("24:00"), None);
    }

    #[test]
    fn cron_fields_ranges_steps_lists_and_either_day() {
        let weekday_mornings = Cron::parse("0 9 * * 1-5").unwrap();
        assert!(weekday_mornings.matches(&utc(at(9, 0))));
        assert!(!weekday_mornings.matches(&utc(at(9, 1))));
        assert!(!weekday_mornings.matches(&utc(at(9, 0) + 2 * 86_400)), "Saturday");
        let quarter = Cron::parse("*/15 8-10 * * *").unwrap();
        assert!(quarter.matches(&utc(at(10, 45))) && !quarter.matches(&utc(at(11, 0))));
        // Day 3 or a Sunday.
        let either = Cron::parse("30 6 3 * 0,7").unwrap();
        assert!(either.matches(&utc(at(6, 30))));
        assert!(either.matches(&utc(at(6, 30) + 3 * 86_400)), "Sunday the 6th");
        assert!(!either.matches(&utc(at(6, 30) + 86_400)));
        for bad in ["* * * *", "60 * * * *", "*/0 * * * *", "5-1 * * * *", "a * * * *"] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn next_and_latest_slots_for_each_schedule_form() {
        let daily = vec![When::Daily { at: "09:10".into() }];
        assert_eq!(next_slot(&daily, at(8, 0), &utc), Some(at(9, 10)));
        assert_eq!(next_slot(&daily, at(9, 10), &utc), Some(at(9, 10) + 86_400));
        let weekdays = vec![When::Weekdays { at: "09:10".into() }];
        assert_eq!(next_slot(&weekdays, at(9, 10) + 86_400, &utc), Some(at(9, 10) + 4 * 86_400), "Friday to Monday");
        let every = vec![When::Every { minutes: 120 }];
        assert_eq!(next_slot(&every, at(9, 10), &utc), Some(at(10, 0)));
        assert_eq!(latest_slot(&every, at(5, 0), at(9, 10), &utc), Some(at(8, 0)));
        let cron = vec![When::Cron { expr: "0 12 * * *".into() }];
        assert_eq!(latest_slot(&cron, at(12, 0), at(13, 0), &utc), None, "after since only");
        assert_eq!(latest_slot(&cron, at(11, 59), at(13, 0), &utc), Some(at(12, 0)));
        assert_eq!(next_slot(&[When::Webhook { token: "t".into() }], at(1, 0), &utc), None);
    }

    #[test]
    fn a_new_automation_waits_for_its_first_minute_then_runs_on_it() {
        let defs = [def("a", vec![When::Daily { at: "09:10".into() }])];
        let mut memory = BTreeMap::new();
        assert!(plan(&defs, &mut memory, BTreeMap::new(), &idle, at(9, 30), &utc).is_empty(), "first look only starts counting");
        assert!(plan(&defs, &mut memory, BTreeMap::new(), &idle, at(9, 30) + 86_400 - 21 * 60, &utc).is_empty());
        let due = plan(&defs, &mut memory, BTreeMap::new(), &idle, at(9, 10) + 86_400 + 20, &utc);
        assert!(matches!(&due[..], [Decision::Run { id, event }] if id == "a" && event.summary == "Scheduled for 09:10"));
        assert!(plan(&defs, &mut memory, BTreeMap::new(), &idle, at(9, 11) + 86_400, &utc).is_empty(), "once per minute");
    }

    #[test]
    fn runs_missed_while_closed_run_once_on_the_next_start() {
        let defs = [def("a", vec![When::Every { minutes: 60 }])];
        let mut memory = BTreeMap::from([("a".to_string(), Memory { checked: Some(at(1, 30)), ..Memory::default() })]);
        let due = plan(&defs, &mut memory, BTreeMap::new(), &idle, at(9, 5), &utc);
        assert_eq!(due.len(), 1, "seven missed hours, one run");
        let Decision::Run { event, .. } = &due[0] else { panic!() };
        assert!(event.summary.contains("missed while BC Agents was closed") && event.key == format!("schedule:{}", at(9, 0)));
        assert!(plan(&defs, &mut memory, BTreeMap::new(), &idle, at(9, 6), &utc).is_empty());
    }

    #[test]
    fn a_busy_automation_keeps_its_events_and_a_reached_cap_drops_them() {
        let mut busy_def = def("a", vec![When::Every { minutes: 1 }]);
        busy_def.daily_cap = 3;
        let defs = [busy_def];
        let mut memory = BTreeMap::from([("a".to_string(), Memory { checked: Some(at(8, 0)), ..Memory::default() })]);
        let event = |k: &str| Event { key: k.into(), summary: k.into(), detail: String::new(), at: 0 };
        let fired = BTreeMap::from([("a".to_string(), vec![event("hook:1"), event("hook:2")])]);
        let busy = |_: &str| Load { active: 1, today: 1 };
        assert!(plan(&defs, &mut memory, fired, &busy, at(8, 1), &utc).is_empty());
        assert_eq!(memory["a"].pending.len(), 3, "the minute and both hook calls wait");
        let free = |_: &str| Load { active: 0, today: 1 };
        let due = plan(&defs, &mut memory, BTreeMap::new(), &free, at(8, 1) + 30, &utc);
        assert!(matches!(&due[..], [Decision::Run { event, .. }] if event.key.starts_with("schedule:")), "oldest first");
        let capped = |_: &str| Load { active: 0, today: 3 };
        let due = plan(&defs, &mut memory, BTreeMap::new(), &capped, at(8, 1) + 40, &utc);
        assert_eq!(due.len(), 2);
        assert!(due.iter().all(|d| matches!(d, Decision::Skip { reason, .. } if reason.contains("cap of 3"))));
        assert!(memory["a"].pending.is_empty());
    }

    #[test]
    fn disabled_automations_never_run_and_do_not_catch_up_when_enabled() {
        let mut off = def("a", vec![When::Daily { at: "09:10".into() }]);
        off.enabled = false;
        let mut memory = BTreeMap::from([("a".to_string(), Memory { checked: Some(at(8, 0)), ..Memory::default() })]);
        let fired = BTreeMap::from([("a".to_string(), vec![Event::default()])]);
        assert!(plan(&[off.clone()], &mut memory, fired, &idle, at(10, 0), &utc).is_empty());
        off.enabled = true;
        assert!(plan(&[off], &mut memory, BTreeMap::new(), &idle, at(10, 1), &utc).is_empty());
        assert!(plan(&[], &mut memory, BTreeMap::new(), &idle, at(10, 2), &utc).is_empty());
        assert!(memory.is_empty(), "a removed automation is forgotten");
    }
}

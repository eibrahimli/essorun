//! Times, dates and days as text. Each has exactly one way to write it.

use std::{fmt, str::FromStr};

use jiff::civil::Date;

use super::{Clock, Day, WEEK, Wrong};

/// Reads `2026-12-24`, and only a day that is in the calendar.
pub(crate) fn date(text: &str) -> Option<Date> {
    let (year, rest) = text.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let year = i16::try_from(number(year, 4)?).ok()?;
    let month = i8::try_from(number(month, 2)?).ok()?;
    let day = i8::try_from(number(day, 2)?).ok()?;
    Date::new(year, month, day).ok()
}

/// Reads a number with exactly this many digits, and nothing else.
fn number(text: &str, digits: usize) -> Option<u16> {
    let fine = text.len() == digits && text.bytes().all(|byte| byte.is_ascii_digit());
    fine.then(|| text.parse().ok())?
}

impl FromStr for Clock {
    type Err = Wrong;

    fn from_str(text: &str) -> Result<Self, Wrong> {
        let read = || {
            let (hour, minute) = text.split_once(':')?;
            let hour = u8::try_from(number(hour, 2)?).ok()?;
            let minute = u8::try_from(number(minute, 2)?).ok()?;
            (hour < 24 && minute < 60).then_some(Self { hour, minute })
        };
        read().ok_or(Wrong::Clock)
    }
}

impl fmt::Display for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl TryFrom<String> for Clock {
    type Error = Wrong;

    fn try_from(text: String) -> Result<Self, Wrong> {
        text.parse()
    }
}

impl From<Clock> for String {
    fn from(clock: Clock) -> Self {
        clock.to_string()
    }
}

impl FromStr for Day {
    type Err = Wrong;

    /// Reads one day, such as `mon`.
    fn from_str(text: &str) -> Result<Self, Wrong> {
        match text {
            "mon" => Ok(Self::Mon),
            "tue" => Ok(Self::Tue),
            "wed" => Ok(Self::Wed),
            "thu" => Ok(Self::Thu),
            "fri" => Ok(Self::Fri),
            "sat" => Ok(Self::Sat),
            "sun" => Ok(Self::Sun),
            _ => Err(Wrong::Days),
        }
    }
}

impl Day {
    /// Reads a list such as `mon-fri`, `mon,wed,sat` or `sat-mon`, which goes
    /// over the weekend. The answer has no doubles and begins with Monday.
    pub fn list(text: &str) -> Result<Vec<Self>, Wrong> {
        let mut chosen = [false; WEEK.len()];
        for part in text.split(',') {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let (first, last) = (first.parse::<Self>()?, last.parse::<Self>()?);
            let mut day = first as usize;
            chosen[day] = true;
            while day != last as usize {
                day = (day + 1) % WEEK.len();
                chosen[day] = true;
            }
        }
        let days = WEEK.into_iter().zip(chosen);
        Ok(days
            .filter_map(|(day, chosen)| chosen.then_some(day))
            .collect())
    }
}

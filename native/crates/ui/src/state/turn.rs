//! The chat turn on screen, from the window's side (`web/transcript.mjs`'s
//! phases, `turnTo`, `turnRunning`, `turnOver`, `turnToJoin`). Whether the
//! core runs a turn is its list row's `running_since`; this is what the
//! window does about it:
//!
//! | Phase | Meaning |
//! |---|---|
//! | idle | no turn read; `ended` is a turn start the window saw end, so a list that still shows it running is stale |
//! | sending | a message handed to the core (`Command::Send`), not yet taken (`Update::TurnJoined`) or refused (`Update::SendRefused`) |
//! | reading | the window applies the turn's events; `status` is the harness's line, `since` the turn's start once known |
//! | detached | the core runs the turn (begun `started_at`) and the window does not read it; the chat stays busy until the list stops showing it running |
//!
//! The page's `waiting` phase (its stream broke mid-turn) is not here:
//! inside one process the turn's updates cannot break off (the core's death
//! is `Update::Fatal`). Nothing in the seam detaches a turn either (the page
//! detached on an event it could not apply, which here is a bug and panics,
//! or on a join the server refused); the phase and its rules are kept as
//! the page has them.

/// The turn's phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Turn {
    /// No turn read.
    Idle {
        /// The start of a turn the window saw end.
        ended: Option<i64>,
    },
    /// A message on its way to the core.
    Sending,
    /// The window reads the turn's events.
    Reading {
        /// The harness's status line.
        status: Option<String>,
        /// The turn's start (epoch ms), once the core said it.
        since: Option<i64>,
    },
    /// The core runs the turn and the window does not read it.
    Detached {
        /// The turn's start, when the list showed it.
        started_at: Option<i64>,
    },
}

/// No turn, none seen ending (`IDLE`).
pub const IDLE: Turn = Turn::Idle { ended: None };

impl Turn {
    fn phase(&self) -> &'static str {
        match self {
            Turn::Idle { .. } => "idle",
            Turn::Sending => "sending",
            Turn::Reading { .. } => "reading",
            Turn::Detached { .. } => "detached",
        }
    }
}

/// The turn after `turn`: `next`, if it can follow it (`turnTo`); any other
/// step is a bug. Leaving the chat goes to idle from any phase; a status
/// line is a reading turn going on reading.
pub fn turn_to(turn: &Turn, next: Turn) -> Turn {
    let allowed: &[&str] = match turn {
        Turn::Idle { .. } => &["idle", "sending", "reading"],
        Turn::Sending => &["reading", "idle"],
        Turn::Reading { .. } => &["reading", "detached", "idle"],
        Turn::Detached { .. } => &["idle"],
    };
    assert!(
        allowed.contains(&next.phase()),
        "The turn cannot go from {} to {}",
        turn.phase(),
        next.phase()
    );
    next
}

/// Whether the chat is busy (`turnRunning`): a turn is held, or the list
/// row (`running_since`) runs one the window did not see end.
pub fn turn_running(turn: &Turn, row_running_since: Option<i64>) -> bool {
    match turn {
        Turn::Idle { ended } => row_running_since.is_some_and(|since| Some(since) != *ended),
        _ => true,
    }
}

/// A detached turn is over once the list stops showing it running
/// (`turnOver`).
pub fn turn_over(turn: &Turn, row_running_since: Option<i64>) -> bool {
    match turn {
        Turn::Detached { started_at } => {
            !(row_running_since.is_some() && row_running_since == *started_at)
        }
        _ => false,
    }
}

/// The start of a turn the core runs that the window should join
/// (`turnToJoin`): idle, and the row runs a turn not seen ending.
pub fn turn_to_join(turn: &Turn, row_running_since: Option<i64>) -> Option<i64> {
    match turn {
        Turn::Idle { ended } => row_running_since.filter(|since| Some(*since) != *ended),
        _ => None,
    }
}

/// Elapsed time for the live working line (`42s`, `3m 5s`, `1h 2m 5s`).
pub fn format_elapsed(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let rem = seconds % 60;
    if hours == 0 {
        format!("{minutes}m {rem}s")
    } else if minutes > 0 {
        format!("{hours}h {minutes}m {rem}s")
    } else if rem > 0 {
        format!("{hours}h {rem}s")
    } else {
        format!("{hours}h")
    }
}

/// Settled work duration (T3 Code `formatDuration` in
/// `packages/shared/src/orchestrationTimingCopy.ts`): `450ms` under 1s,
/// `4.2s` under 10s, `42s` under 1m, `5m 54s` under 1h, `1h 2m 5s` from 1h.
pub fn format_duration(duration_ms: i64) -> String {
    if duration_ms <= 0 {
        return "0ms".to_string();
    }
    if duration_ms < 1_000 {
        return format!("{duration_ms}ms");
    }
    if duration_ms < 10_000 {
        let tenths = (duration_ms + 50) / 100;
        let whole = tenths / 10;
        let frac = tenths % 10;
        return if frac == 0 {
            format!("{whole}s")
        } else {
            format!("{whole}.{frac}s")
        };
    }
    let total_seconds = (duration_ms + 500) / 1_000;
    if total_seconds < 60 {
        return format!("{total_seconds}s");
    }
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if hours == 0 {
        return format!("{minutes}m {seconds}s");
    }
    if minutes > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if seconds > 0 {
        format!("{hours}h {seconds}s")
    } else {
        format!("{hours}h")
    }
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS(.sss)?Z`) into Unix
/// epoch milliseconds.
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let num = |s: &str| s.parse::<i64>().ok();
    let year = num(&text[0..4])?;
    let month = num(&text[5..7])?;
    let day = num(&text[8..10])?;
    let hour = num(&text[11..13])?;
    let min = num(&text[14..16])?;
    let sec = num(&text[17..19])?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let rest = &text[19..];
    let rest = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z'))?;
    let ms = if rest.is_empty() {
        0
    } else {
        let frac = rest.strip_prefix('.')?;
        if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut padded = [b'0'; 3];
        for (i, b) in frac.bytes().take(3).enumerate() {
            padded[i] = b;
        }
        std::str::from_utf8(&padded).ok()?.parse::<i64>().ok()?
    };
    // Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((((days * 24 + hour) * 60 + min) * 60 + sec) * 1_000 + ms)
}

/// The working line (`Ticker`): `Working for <elapsed>`, or
/// `<status> · <elapsed>` with the harness's status.
pub fn working_line(status: Option<&str>, elapsed_ms: i64) -> String {
    match status {
        Some(status) => format!("{status} \u{b7} {}", format_elapsed(elapsed_ms)),
        None => format!("Working for {}", format_elapsed(elapsed_ms)),
    }
}

/// The working line's status while the turn is detached.
pub const DETACHED_STATUS: &str = "Still working, shown when it ends";

#[cfg(test)]
mod tests {
    //! `test/transcript.test.js`, the cases of the turn's phases (the
    //! grouping and event cases are in `state::transcript`'s tests).
    use super::*;

    fn reading(status: Option<&str>) -> Turn {
        Turn::Reading {
            status: status.map(str::to_string),
            since: None,
        }
    }

    #[test]
    fn the_page_joins_a_running_turn_only_while_it_holds_no_stream_and_has_not_seen_it_end() {
        assert_eq!(turn_to_join(&IDLE, Some(100)), Some(100));
        assert!(turn_running(&IDLE, Some(100)));
        assert_eq!(turn_to_join(&reading(None), Some(100)), None);
        assert!(turn_running(&Turn::Sending, None));
        // The list still shows a turn the window saw end: stale, not joined.
        let ended = Turn::Idle { ended: Some(100) };
        assert_eq!(turn_to_join(&ended, Some(100)), None);
        assert!(!turn_running(&ended, Some(100)));
        // A later turn in the same chat is.
        assert_eq!(turn_to_join(&ended, Some(200)), Some(200));
        assert!(!turn_running(&IDLE, None));
    }

    #[test]
    fn the_turn_moves_only_along_its_phase_table() {
        let detached = Turn::Detached {
            started_at: Some(100),
        };
        // A send, read to its end; a status line is reading going on reading.
        assert_eq!(turn_to(&IDLE, Turn::Sending), Turn::Sending);
        assert_eq!(turn_to(&Turn::Sending, reading(None)), reading(None));
        assert_eq!(
            turn_to(&reading(None), reading(Some("Retrying"))),
            reading(Some("Retrying"))
        );
        assert_eq!(
            turn_to(&reading(None), Turn::Idle { ended: Some(100) }),
            Turn::Idle { ended: Some(100) }
        );
        // A joined turn, or one the window stops reading.
        assert_eq!(turn_to(&IDLE, reading(None)), reading(None));
        assert_eq!(turn_to(&reading(None), detached.clone()), detached);
        // Leaving the chat goes to idle from every phase.
        for turn in [IDLE, Turn::Sending, reading(None), detached.clone()] {
            assert_eq!(turn_to(&turn, IDLE), IDLE);
        }
        // Nothing is sent or joined while a turn is held, and only a turn
        // being read can be detached from.
        for (from, to, text) in [
            (
                detached.clone(),
                Turn::Sending,
                "cannot go from detached to sending",
            ),
            (
                detached.clone(),
                reading(None),
                "cannot go from detached to reading",
            ),
            (
                reading(None),
                Turn::Sending,
                "cannot go from reading to sending",
            ),
            (
                Turn::Sending,
                Turn::Sending,
                "cannot go from sending to sending",
            ),
            (IDLE, detached.clone(), "cannot go from idle to detached"),
            (
                Turn::Sending,
                detached.clone(),
                "cannot go from sending to detached",
            ),
        ] {
            let failed = std::panic::catch_unwind(|| turn_to(&from, to.clone()))
                .expect_err("a step off the table panics");
            let message = failed.downcast_ref::<String>().cloned().unwrap_or_default();
            assert!(message.contains(text), "{message}");
        }
    }

    #[test]
    fn a_detached_turn_keeps_the_chat_busy_until_the_list_stops_showing_it_running() {
        let detached = Turn::Detached {
            started_at: Some(100),
        };
        assert!(turn_running(&detached, Some(100)));
        assert_eq!(turn_to_join(&detached, Some(100)), None);
        assert!(!turn_over(&detached, Some(100)));
        // The list says it ended, or shows a later turn of the chat.
        assert!(turn_over(&detached, None));
        assert!(turn_over(&detached, Some(200)));
        // A sent turn the list never showed is not waited for.
        assert!(turn_over(&Turn::Detached { started_at: None }, None));
        // Idle again, with that turn seen to end, a list that still shows it
        // is stale.
        let ended = Turn::Idle { ended: Some(100) };
        assert_eq!(turn_to_join(&ended, Some(100)), None);
        assert!(!turn_running(&ended, Some(100)));
        assert_eq!(turn_to_join(&ended, Some(200)), Some(200));
        for turn in [IDLE, reading(None), Turn::Sending] {
            assert!(!turn_over(&turn, None));
        }
    }

    #[test]
    fn the_working_line_reads_as_the_ticker() {
        assert_eq!(format_elapsed(-5), "0s");
        assert_eq!(format_elapsed(42_900), "42s");
        assert_eq!(format_elapsed(185_000), "3m 5s");
        assert_eq!(format_elapsed(7_200_000), "2h");
        assert_eq!(format_elapsed(3_725_000), "1h 2m 5s");
        assert_eq!(format_duration(450), "450ms");
        assert_eq!(format_duration(4_240), "4.2s");
        assert_eq!(format_duration(4_000), "4s");
        assert_eq!(format_duration(59_400), "59s");
        assert_eq!(format_duration(59_600), "1m 0s");
        assert_eq!(format_duration(354_000), "5m 54s");
        assert_eq!(format_duration(3_725_000), "1h 2m 5s");
        assert_eq!(
            parse_iso_ms("2026-11-17T10:00:00.250Z"),
            parse_iso_ms("2026-11-17T10:00:00.000Z").map(|t| t + 250)
        );
        assert_eq!(working_line(None, 3_000), "Working for 3s");
        assert_eq!(
            working_line(Some("Compacting context"), 61_000),
            "Compacting context \u{b7} 1m 1s"
        );
    }
}

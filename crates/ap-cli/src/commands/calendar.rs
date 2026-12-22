//! `algopal calendar`: scheduled macro releases from official ICS files and the
//! local override file.
//!
//! BEA publishes an official ICS whose `DTSTART` values are UTC. BLS publishes
//! an ICS too, but this build never calls `bls.gov` (H-04); the operator supplies
//! a locally downloaded file and prefixes it with `bls:`. Both are parsed by
//! [`ap_data::MacroCalendar`], merged with `calendar_overrides.toml`, filtered to
//! the half-open `[from, to)` range, sorted, and only then limited.

use std::path::{Path, PathBuf};

use ap_config::AppPaths;
use ap_data::{MacroCalendar, MacroSource, import_ics_file, load_overrides_file};
use serde_json::{Value, json};

use super::parse_date;
use crate::cli::CalendarArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Default override file name under the configuration directory.
pub(super) const OVERRIDES_FILE: &str = "calendar_overrides.toml";

/// Run `algopal calendar`.
///
/// # Errors
///
/// Returns a typed error for an invalid date range, an unknown ICS prefix, a
/// missing or malformed schedule file, and a missing or malformed override file.
pub fn run(args: &CalendarArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let start = parse_date(&args.from, "from")?;
    let end = parse_date(&args.to, "to")?;
    if start >= end {
        return Err(CliError::validation(
            "range",
            "--from must be before --to (the range is half-open)",
        ));
    }

    let mut calendar = MacroCalendar::default();
    for raw in &args.ics {
        let (source, path) = ics_spec(raw);
        let imported = load_ics(source, &path)?;
        calendar = calendar.merge(&imported);
    }
    if let Some(path) = overrides_path(args.overrides.as_ref())? {
        let overrides = load_overrides_file(&path)
            .map_err(|error| CliError::validation("overrides", error.to_string()))?;
        calendar = calendar.merge(&overrides);
    }

    let mut events: Vec<&ap_data::MacroEvent> = calendar.events_between(start, end).collect();
    events.sort_by(|left, right| {
        left.scheduled_at
            .cmp(&right.scheduled_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    if let Some(limit) = args.limit {
        events.truncate(limit);
    }

    if events.is_empty() {
        out.text("no scheduled macro events in the requested range")?;
    } else {
        out.text("SCHEDULED (UTC)       IMPACT  SOURCE  TITLE")?;
        for event in &events {
            out.text(&line(event))?;
        }
    }

    let payload: Vec<Value> = events.iter().map(|event| event_json(event)).collect();
    Ok(Outcome::Done {
        data: json!({
            "from": args.from,
            "to": args.to,
            "count": payload.len(),
            "events": payload,
        }),
    })
}

/// Splits a `--ics` value into its publisher and path.
///
/// `bea:PATH` and `bls:PATH` select the publisher explicitly; a bare path is a
/// BEA schedule. The prefix is matched case-insensitively and only when it is
/// exactly one of the two tags, so a Windows drive letter is never mistaken for
/// a source.
fn ics_spec(raw: &str) -> (MacroSource, PathBuf) {
    if let Some(rest) = strip_prefix_ignore_ascii_case(raw, "bea:") {
        return (MacroSource::Bea, PathBuf::from(rest));
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(raw, "bls:") {
        return (MacroSource::Bls, PathBuf::from(rest));
    }
    (MacroSource::Bea, PathBuf::from(raw))
}

/// Case-insensitive `str::strip_prefix` for an ASCII tag.
fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| value.get(prefix.len()..))
        .flatten()
}

/// Reads one ICS schedule, failing clearly when the file is absent.
fn load_ics(source: MacroSource, path: &Path) -> Result<MacroCalendar, CliError> {
    if !path.is_file() {
        return Err(CliError::validation(
            "ics",
            format!("ICS file not found: {}", path.display()),
        ));
    }
    import_ics_file(path, source)
        .map_err(|error| CliError::validation("ics", format!("{}: {error}", path.display())))
}

/// The override file to load: the explicit path (which must exist), or the
/// default under the config directory when it exists.
fn overrides_path(explicit: Option<&PathBuf>) -> Result<Option<PathBuf>, CliError> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(CliError::validation(
                "overrides",
                format!("override file not found: {}", path.display()),
            ));
        }
        return Ok(Some(path.clone()));
    }
    let paths = AppPaths::discover()?;
    let path = paths.config_dir.join(OVERRIDES_FILE);
    Ok(path.is_file().then_some(path))
}

/// One aligned event line: time, impact, source, title.
fn line(event: &ap_data::MacroEvent) -> String {
    format!(
        "{:<21} {:<7} {:<7} {}",
        event.scheduled_at,
        event.impact.as_str(),
        event.source.as_str(),
        event.title
    )
}

/// The machine payload for one event, with UTC time and stable enums.
fn event_json(event: &ap_data::MacroEvent) -> Value {
    json!({
        "id": &event.id,
        "source": event.source.as_str(),
        "country": event.country.as_str(),
        "impact": event.impact.as_str(),
        "scheduledAt": event.scheduled_at.to_string(),
        "title": &event.title,
        "notes": &event.notes,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use ap_data::MacroSource;

    use super::{ics_spec, line, strip_prefix_ignore_ascii_case};

    #[test]
    fn parses_explicit_and_default_sources() {
        assert_eq!(
            ics_spec("bea:/tmp/bea.ics"),
            (MacroSource::Bea, PathBuf::from("/tmp/bea.ics"))
        );
        assert_eq!(
            ics_spec("bls:/tmp/bls.ics"),
            (MacroSource::Bls, PathBuf::from("/tmp/bls.ics"))
        );
        assert_eq!(
            ics_spec("/tmp/calendar.ics"),
            (MacroSource::Bea, PathBuf::from("/tmp/calendar.ics"))
        );
        assert_eq!(
            ics_spec("C:/Users/me/bls.ics"),
            (MacroSource::Bea, PathBuf::from("C:/Users/me/bls.ics"))
        );
    }

    #[test]
    fn prefix_matching_is_ascii_case_insensitive() {
        assert_eq!(strip_prefix_ignore_ascii_case("BLS:x", "bls:"), Some("x"));
        assert_eq!(strip_prefix_ignore_ascii_case("nope", "bls:"), None);
    }

    #[test]
    fn renders_time_impact_source_and_title() {
        let event = ap_data::MacroEvent::new(
            "BLS-test",
            "Consumer Price Index",
            ap_data::Country::Us,
            ap_data::MacroImpact::High,
            "2027-01-13T13:30:00Z".parse().unwrap(),
            MacroSource::Bls,
        )
        .unwrap();

        let text = line(&event);
        assert!(text.contains("2027-01-13T13:30:00Z"));
        assert!(text.contains("HIGH"));
        assert!(text.contains("BLS"));
        assert!(text.contains("Consumer Price Index"));
    }
}

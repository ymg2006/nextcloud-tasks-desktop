//! iCalendar VTODO projection and serialization of newly created local tasks.
use std::{collections::HashSet, io::Cursor};

use chrono::{DateTime, Datelike, Utc};
use ical::{IcalParser, property::Property};
use ical_lossless::{
    component::vtodo::VTODO,
    prop::{description::DESCRIPTION, recurrence_id::RECURRENCE_ID, summary::SUMMARY},
    tree::{
        cst::{IcalCst, IcalItem},
        line::IcalLine,
    },
};
use icalendar::{Calendar, Component, Todo as CalendarTodo, TodoStatus};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid iCalendar resource")]
    Invalid,
    #[error("ambiguous or unsupported iCalendar resource")]
    Ambiguous,
}

/// A direct edit of a single, non-recurring task.
#[derive(Debug, Clone)]
pub enum TaskEdit {
    Start(Option<String>),
    Status(String),
    Percent(u8),
    Location(String),
    Categories(Vec<String>),
    Parent(Option<String>),
    Url(String),
    Class(String),
}

pub fn edit_task(original: &[u8], edit: &TaskEdit) -> Result<Vec<u8>, Error> {
    let tasks = parse_resource(original)?;
    if tasks.len() != 1
        || tasks[0].recurrence_id.is_some()
        || tasks[0].recurrence_rule.is_some()
        || tasks[0].has_recurrence_dates
    {
        return Err(Error::Ambiguous);
    }
    let task = &tasks[0];
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|l| l.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        || tree.components::<VTODO>().count() != 1
    {
        return Err(Error::Ambiguous);
    }
    let todo = tree
        .items
        .iter_mut()
        .find_map(|i| match i {
            IcalItem::Component(c)
                if c.begin
                    .as_ref()
                    .is_some_and(|l| l.raw_value_str().eq_ignore_ascii_case("VTODO")) =>
            {
                Some(c)
            }
            _ => None,
        })
        .ok_or(Error::Ambiguous)?;
    let clean = |s: &str| !s.chars().any(|c| c.is_control() && c != '\n');
    let mut lines: Vec<IcalLine> = Vec::new();
    let wire: String;
    let names: &[&str] = match edit {
        TaskEdit::Start(value) => {
            if let Some(old) = &task.start {
                date_value(old)?;
            }
            if let Some(value) = value {
                let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                    .map_err(|_| Error::Invalid)?;
                if date.format("%Y-%m-%d").to_string() != *value {
                    return Err(Error::Invalid);
                }
                if let Some(due) = &task.due
                    && date > date_value(due)?
                {
                    return Err(Error::Invalid);
                }
                wire = format!("DTSTART;VALUE=DATE:{}\r\n", date.format("%Y%m%d"));
                lines.push(
                    IcalLine::take(wire.as_bytes())
                        .map_err(|_| Error::Invalid)?
                        .0,
                );
            }
            &["DTSTART"]
        }
        TaskEdit::Status(status) => {
            if !["NEEDS-ACTION", "IN-PROCESS", "COMPLETED", "CANCELLED"].contains(&status.as_str())
            {
                return Err(Error::Invalid);
            }
            let percent = if status == "COMPLETED" {
                100
            } else if status == "IN-PROCESS" {
                task.percent_complete
                    .as_ref()
                    .and_then(|r| r.value.parse::<u8>().ok())
                    .filter(|v| *v > 0 && *v < 100)
                    .unwrap_or(1)
            } else {
                0
            };
            lines.push(IcalLine::text("STATUS", status));
            lines.push(IcalLine::text("PERCENT-COMPLETE", percent.to_string()));
            if status == "COMPLETED" {
                lines.push(IcalLine::text(
                    "COMPLETED",
                    Utc::now().format("%Y%m%dT%H%M%SZ").to_string(),
                ));
            }
            &["STATUS", "PERCENT-COMPLETE", "COMPLETED"]
        }
        TaskEdit::Percent(value) => {
            if *value > 100 {
                return Err(Error::Invalid);
            }
            let status = if *value == 100 {
                "COMPLETED"
            } else if *value == 0 {
                "NEEDS-ACTION"
            } else {
                "IN-PROCESS"
            };
            lines.push(IcalLine::text("STATUS", status));
            lines.push(IcalLine::text("PERCENT-COMPLETE", value.to_string()));
            if *value == 100 {
                lines.push(IcalLine::text(
                    "COMPLETED",
                    Utc::now().format("%Y%m%dT%H%M%SZ").to_string(),
                ));
            }
            &["STATUS", "PERCENT-COMPLETE", "COMPLETED"]
        }
        TaskEdit::Location(v) => {
            if !clean(v) {
                return Err(Error::Invalid);
            }
            if !v.is_empty() {
                lines.push(IcalLine::text("LOCATION", v));
            }
            &["LOCATION"]
        }
        TaskEdit::Categories(values) => {
            for v in values {
                if v.is_empty() || !clean(v) {
                    return Err(Error::Invalid);
                }
                lines.push(IcalLine::text("CATEGORIES", v));
            }
            &["CATEGORIES"]
        }
        TaskEdit::Parent(v) => {
            if let Some(v) = v {
                if v.is_empty() || !clean(v) || v == &task.uid {
                    return Err(Error::Invalid);
                }
                lines.push(IcalLine::text("RELATED-TO", v));
            }
            &["RELATED-TO"]
        }
        TaskEdit::Url(v) => {
            if !v.is_empty() {
                if v.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    return Err(Error::Invalid);
                }
                wire = format!("URL:{}\r\n", v);
                lines.push(
                    IcalLine::take(wire.as_bytes())
                        .map_err(|_| Error::Invalid)?
                        .0,
                );
            }
            &["URL"]
        }
        TaskEdit::Class(v) => {
            if !["PUBLIC", "PRIVATE", "CONFIDENTIAL"].contains(&v.as_str()) {
                return Err(Error::Invalid);
            }
            lines.push(IcalLine::text("CLASS", v));
            &["CLASS"]
        }
    };
    // Refuse to discard parameters or multiple values whose semantics are unknown.
    for name in names {
        let existing: Vec<_> = todo
            .items
            .iter()
            .filter_map(|i| match i {
                IcalItem::Prop(l) if l.name.get().eq_ignore_ascii_case(name) => Some(l),
                _ => None,
            })
            .collect();
        if (*name != "CATEGORIES" && existing.len() > 1)
            || existing.iter().any(|l| {
                !l.params.is_empty()
                    && *name != "DTSTART"
                    && !(*name == "RELATED-TO"
                        && l.params.len() == 1
                        && l.params[0].name.get().eq_ignore_ascii_case("RELTYPE")
                        && l.params[0].values.len() == 1
                        && l.params[0].values[0].get().eq_ignore_ascii_case("PARENT"))
            })
        {
            return Err(Error::Ambiguous);
        }
    }
    todo.items.retain(|i| !matches!(i, IcalItem::Prop(l) if names.iter().any(|n| l.name.get().eq_ignore_ascii_case(n))));
    for line in lines {
        todo.push_line(line);
    }
    Ok(tree.to_bytes())
}

/// Add, replace, or remove this application's explicitly shared DISPLAY alarm.
/// Other alarms are left untouched. If another client adds properties to our
/// alarm, refuse to overwrite them instead of silently discarding data.
pub fn replace_server_reminder(
    original: &[u8],
    at: Option<DateTime<Utc>>,
) -> Result<Vec<u8>, Error> {
    let encoded = at.map(|at| format!("BEGIN:VCALENDAR\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Task reminder\r\nTRIGGER;VALUE=DATE-TIME:{}\r\nX-NEXTCLOUD-TASKS-SERVER-REMINDER:1\r\nEND:VALARM\r\nEND:VCALENDAR\r\n", at.format("%Y%m%dT%H%M%SZ")));
    let tasks = parse_resource(original)?;
    if tasks
        .iter()
        .filter(|task| task.recurrence_id.is_none())
        .count()
        != 1
    {
        return Err(Error::Ambiguous);
    }
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        || tree.components::<VTODO>().count() != tasks.len()
    {
        return Err(Error::Ambiguous);
    }
    let mut masters = tree.items.iter_mut().filter_map(|item| match item {
        IcalItem::Component(child)
            if child
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
                && child.prop::<RECURRENCE_ID>().is_none() =>
        {
            Some(child)
        }
        _ => None,
    });
    let master = masters.next().ok_or(Error::Ambiguous)?;
    if masters.next().is_some() {
        return Err(Error::Ambiguous);
    }
    let mut owned = Vec::new();
    for (index, item) in master.items.iter().enumerate() {
        if let IcalItem::Component(child) = item {
            let markers: Vec<_> = child
                .items
                .iter()
                .filter_map(|item| match item {
                    IcalItem::Prop(line)
                        if line
                            .name
                            .get()
                            .eq_ignore_ascii_case("X-NEXTCLOUD-TASKS-SERVER-REMINDER") =>
                    {
                        Some(line)
                    }
                    _ => None,
                })
                .collect();
            if !markers.is_empty() {
                if markers.len() != 1 || markers[0].raw_value_str() != "1" || !markers[0].params.is_empty() || !child.begin.as_ref().is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VALARM")) || child.items.len() != 4 || child.items.iter().any(|item| !matches!(item, IcalItem::Prop(line) if ["ACTION", "DESCRIPTION", "TRIGGER", "X-NEXTCLOUD-TASKS-SERVER-REMINDER"].iter().any(|name| line.name.get().eq_ignore_ascii_case(name)))) {
                    return Err(Error::Ambiguous);
                }
                for name in [
                    "ACTION",
                    "DESCRIPTION",
                    "TRIGGER",
                    "X-NEXTCLOUD-TASKS-SERVER-REMINDER",
                ] {
                    if child.items.iter().filter(|item| matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case(name))).count() != 1 { return Err(Error::Ambiguous); }
                }
                let trigger = child
                    .items
                    .iter()
                    .find_map(|item| match item {
                        IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("TRIGGER") => {
                            Some(line.raw_value_str())
                        }
                        _ => None,
                    })
                    .ok_or(Error::Ambiguous)?;
                if chrono::NaiveDateTime::parse_from_str(&trigger, "%Y%m%dT%H%M%SZ").is_err() {
                    return Err(Error::Ambiguous);
                }
                let expected = format!(
                    "BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Task reminder\r\nTRIGGER;VALUE=DATE-TIME:{trigger}\r\nX-NEXTCLOUD-TASKS-SERVER-REMINDER:1\r\nEND:VALARM\r\n"
                );
                if child.to_bytes() != expected.as_bytes() {
                    return Err(Error::Ambiguous);
                }
                owned.push(index);
            }
        }
    }
    if owned.len() > 1 {
        return Err(Error::Ambiguous);
    }
    if let Some(index) = owned.first() {
        master.items.remove(*index);
    }
    if let Some(encoded) = encoded.as_ref() {
        let mut alarm = IcalCst::parse(encoded.as_bytes()).map_err(|_| Error::Invalid)?;
        if alarm.items.len() != 1 {
            return Err(Error::Invalid);
        }
        master.items.push(alarm.items.remove(0));
    }
    Ok(tree.to_bytes())
}

/// Read only this application's server reminder, rejecting ambiguous edits.
pub fn server_reminder(original: &[u8]) -> Result<Option<DateTime<Utc>>, Error> {
    replace_server_reminder(original, None)?;
    let tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    for item in &tree.items {
        if let IcalItem::Component(todo) = item
            && todo
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
            && todo.prop::<RECURRENCE_ID>().is_none()
        {
            for item in &todo.items {
                if let IcalItem::Component(alarm) = item {
                    let owned = alarm.items.iter().any(|item| matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("X-NEXTCLOUD-TASKS-SERVER-REMINDER")));
                    if owned {
                        let trigger = alarm
                            .items
                            .iter()
                            .find_map(|item| match item {
                                IcalItem::Prop(line)
                                    if line.name.get().eq_ignore_ascii_case("TRIGGER") =>
                                {
                                    Some(line.raw_value_str())
                                }
                                _ => None,
                            })
                            .ok_or(Error::Ambiguous)?;
                        let parsed =
                            chrono::NaiveDateTime::parse_from_str(&trigger, "%Y%m%dT%H%M%SZ")
                                .map_err(|_| Error::Ambiguous)?;
                        return Ok(Some(parsed.and_utc()));
                    }
                }
            }
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawValue {
    pub value: String,
    pub parameters: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Todo {
    pub uid: String,
    pub recurrence_id: Option<RawValue>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub completed_at: Option<RawValue>,
    pub percent_complete: Option<RawValue>,
    pub priority: Option<RawValue>,
    pub location: Option<String>,
    pub url: Option<RawValue>,
    pub class: Option<String>,
    pub categories: Vec<String>,
    pub parent_uids: Vec<String>,
    pub due: Option<RawValue>,
    pub start: Option<RawValue>,
    pub recurrence_rule: Option<String>,
    pub has_recurrence_dates: bool,
    pub alarms: usize,
}

/// Return the next all-day occurrence for a simple finite daily, weekly, monthly or yearly
/// series, on or after `from`. Resources with exceptions or other rule
/// components are rejected rather than producing a misleading date.
pub fn next_simple_occurrence(
    bytes: &[u8],
    from: chrono::NaiveDate,
) -> Result<Option<chrono::NaiveDate>, Error> {
    let tasks = parse_resource(bytes)?;
    next_simple_occurrence_for_tasks(&tasks, from)
}

/// Calculate from a complete parsed resource, including detached components.
pub fn next_simple_occurrence_for_tasks(
    tasks: &[Todo],
    from: chrono::NaiveDate,
) -> Result<Option<chrono::NaiveDate>, Error> {
    if tasks.len() != 1 || tasks[0].recurrence_id.is_some() || tasks[0].has_recurrence_dates {
        return Err(Error::Ambiguous);
    }
    let task = &tasks[0];
    let start = task.start.as_ref().ok_or(Error::Ambiguous)?;
    if start.parameters.len() != 1
        || !start.parameters[0].0.eq_ignore_ascii_case("VALUE")
        || start.parameters[0].1.len() != 1
        || !start.parameters[0].1[0].eq_ignore_ascii_case("DATE")
    {
        return Err(Error::Ambiguous);
    }
    let start =
        chrono::NaiveDate::parse_from_str(&start.value, "%Y%m%d").map_err(|_| Error::Invalid)?;
    let rule = task.recurrence_rule.as_deref().ok_or(Error::Ambiguous)?;
    let mut frequency = None;
    let mut count = None;
    for part in rule.split(';') {
        let (key, value) = part.split_once('=').ok_or(Error::Ambiguous)?;
        match key {
            "FREQ" if frequency.is_none() => {
                frequency = Some(match value {
                    "DAILY" => 1_i64,
                    "WEEKLY" => 7,
                    "MONTHLY" => 0,
                    "YEARLY" => -1,
                    _ => return Err(Error::Ambiguous),
                })
            }
            "COUNT" if count.is_none() => {
                count = Some(value.parse::<u32>().map_err(|_| Error::Invalid)?)
            }
            _ => return Err(Error::Ambiguous),
        }
    }
    let step = frequency.ok_or(Error::Ambiguous)?;
    let count = count.filter(|value| *value > 0).ok_or(Error::Invalid)?;
    if step <= 0 {
        let mut found = 0_u32;
        let mut offset = 0_i64;
        loop {
            let start_month = i64::from(start.year()) * 12 + i64::from(start.month0());
            let month_index = start_month + offset * if step == 0 { 1 } else { 12 };
            let year = month_index.div_euclid(12);
            if year > 9999 {
                return Ok(None);
            }
            let month = month_index.rem_euclid(12) as u32 + 1;
            if let Some(date) = chrono::NaiveDate::from_ymd_opt(year as i32, month, start.day()) {
                found += 1;
                if date >= from {
                    return Ok(Some(date));
                }
                if found == count {
                    return Ok(None);
                }
            }
            offset += 1;
        }
    }
    let elapsed = (from - start).num_days().max(0);
    let index = (elapsed + step - 1) / step;
    if index >= i64::from(count) {
        return Ok(None);
    }
    start
        .checked_add_signed(chrono::Duration::days(index * step))
        .map(Some)
        .ok_or(Error::Invalid)
}

#[derive(Debug, PartialEq, Eq)]
pub enum SummaryMerge {
    /// There is no local change to apply, or the remote already has it.
    KeepRemote(Vec<u8>),
    /// The local change was applied to the latest remote representation.
    Merged(Vec<u8>),
    /// Both sides changed the summary differently; no bytes were overwritten.
    Conflict {
        base: Option<String>,
        local: String,
        remote: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum DescriptionMerge {
    KeepRemote(Vec<u8>),
    Merged(Vec<u8>),
    Conflict {
        base: Option<String>,
        local: String,
        remote: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum CompletionMerge {
    KeepRemote(Vec<u8>),
    Merged(Vec<u8>),
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PriorityMerge {
    KeepRemote(Vec<u8>),
    Merged(Vec<u8>),
    Conflict { base: u8, local: u8, remote: u8 },
}

#[derive(Debug, PartialEq, Eq)]
pub enum DueDateMerge {
    KeepRemote(Vec<u8>),
    Merged(Vec<u8>),
    Conflict {
        base: Option<chrono::NaiveDate>,
        local: Option<chrono::NaiveDate>,
        remote: Option<chrono::NaiveDate>,
    },
}

fn date_value(raw: &RawValue) -> Result<chrono::NaiveDate, Error> {
    if raw.parameters.len() != 1
        || !raw.parameters[0].0.eq_ignore_ascii_case("VALUE")
        || raw.parameters[0].1.len() != 1
        || !raw.parameters[0].1[0].eq_ignore_ascii_case("DATE")
        || raw.value.len() != 8
    {
        return Err(Error::Ambiguous);
    }
    let date =
        chrono::NaiveDate::parse_from_str(&raw.value, "%Y%m%d").map_err(|_| Error::Ambiguous)?;
    if date.format("%Y%m%d").to_string() != raw.value {
        return Err(Error::Ambiguous);
    }
    Ok(date)
}

fn master_due(tasks: &[Todo]) -> Result<(&Todo, Option<chrono::NaiveDate>), Error> {
    let mut masters = tasks.iter().filter(|task| task.recurrence_id.is_none());
    let task = masters.next().ok_or(Error::Ambiguous)?;
    if masters.next().is_some() {
        return Err(Error::Ambiguous);
    }
    Ok((task, task.due.as_ref().map(date_value).transpose()?))
}

/// Edit only a DATE-valued DUE. Timed or parameterized dates are rejected so
/// their timezone and semantics cannot be silently replaced by an all-day date.
pub fn replace_master_due_date(
    original: &[u8],
    due: Option<chrono::NaiveDate>,
) -> Result<Vec<u8>, Error> {
    let tasks = parse_resource(original)?;
    let (task, _) = master_due(&tasks)?;
    if let (Some(due), Some(start)) = (due, task.start.as_ref())
        && due < date_value(start)?
    {
        return Err(Error::Invalid);
    }
    let encoded = due.map(|date| format!("DUE;VALUE=DATE:{}\r\n", date.format("%Y%m%d")));
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        || tree.components::<VTODO>().count() != tasks.len()
    {
        return Err(Error::Ambiguous);
    }
    let mut master = None;
    for item in &mut tree.items {
        if let IcalItem::Component(child) = item
            && child
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
            && child.prop::<RECURRENCE_ID>().is_none()
        {
            if master.is_some() {
                return Err(Error::Ambiguous);
            }
            master = Some(child);
        }
    }
    let master = master.ok_or(Error::Ambiguous)?;
    master.items.retain(
        |item| !matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("DUE")),
    );
    if let Some(encoded) = encoded.as_ref() {
        let (line, rest) = IcalLine::take(encoded.as_bytes()).map_err(|_| Error::Invalid)?;
        if !rest.is_empty() {
            return Err(Error::Invalid);
        }
        master.push_line(line);
    }
    Ok(tree.to_bytes())
}

/// Merge a local all-day due date with an independently changed remote task.
pub fn merge_master_due_date(
    base: &[u8],
    local: Option<chrono::NaiveDate>,
    remote: &[u8],
) -> Result<DueDateMerge, Error> {
    for bytes in [base, remote] {
        let tree = IcalCst::parse(bytes).map_err(|_| Error::Invalid)?;
        if tree.to_bytes() != bytes
            || !tree
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        {
            return Err(Error::Ambiguous);
        }
    }
    let before_tasks = parse_resource(base)?;
    let latest_tasks = parse_resource(remote)?;
    let (before, before_due) = master_due(&before_tasks)?;
    let (latest, latest_due) = master_due(&latest_tasks)?;
    if before.uid != latest.uid {
        return Err(Error::Ambiguous);
    }
    if before_due == local || latest_due == local {
        return Ok(DueDateMerge::KeepRemote(remote.to_vec()));
    }
    if before_due == latest_due {
        return Ok(DueDateMerge::Merged(replace_master_due_date(
            remote, local,
        )?));
    }
    Ok(DueDateMerge::Conflict {
        base: before_due,
        local,
        remote: latest_due,
    })
}

fn master_priority(tasks: &[Todo]) -> Result<(&Todo, u8), Error> {
    let mut masters = tasks.iter().filter(|task| task.recurrence_id.is_none());
    let task = masters.next().ok_or(Error::Ambiguous)?;
    if masters.next().is_some() {
        return Err(Error::Ambiguous);
    }
    let priority = match &task.priority {
        None => 0,
        Some(raw) if raw.parameters.is_empty() && raw.value.len() == 1 => raw
            .value
            .parse::<u8>()
            .ok()
            .filter(|value| *value <= 9)
            .ok_or(Error::Ambiguous)?,
        _ => return Err(Error::Ambiguous),
    };
    Ok((task, priority))
}

/// Edit the master priority while preserving other properties and exceptions.
pub fn replace_master_priority(original: &[u8], priority: u8) -> Result<Vec<u8>, Error> {
    if priority > 9 {
        return Err(Error::Invalid);
    }
    let tasks = parse_resource(original)?;
    master_priority(&tasks)?;
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        || tree.components::<VTODO>().count() != tasks.len()
    {
        return Err(Error::Ambiguous);
    }
    let mut master = None;
    for item in &mut tree.items {
        if let IcalItem::Component(child) = item
            && child
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
            && child.prop::<RECURRENCE_ID>().is_none()
        {
            if master.is_some() {
                return Err(Error::Ambiguous);
            }
            master = Some(child);
        }
    }
    let master = master.ok_or(Error::Ambiguous)?;
    master.items.retain(|item| !matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("PRIORITY")));
    let priority_text = priority.to_string();
    master.push_line(IcalLine::text("PRIORITY", &priority_text));
    Ok(tree.to_bytes())
}

/// Three-way merge a priority edit, retaining independent remote changes.
pub fn merge_master_priority(
    base: &[u8],
    local: u8,
    remote: &[u8],
) -> Result<PriorityMerge, Error> {
    if local > 9 {
        return Err(Error::Invalid);
    }
    for data in [base, remote] {
        let tree = IcalCst::parse(data).map_err(|_| Error::Invalid)?;
        if tree.to_bytes() != data
            || !tree
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        {
            return Err(Error::Ambiguous);
        }
    }
    let base_tasks = parse_resource(base)?;
    let remote_tasks = parse_resource(remote)?;
    let (before, base_priority) = master_priority(&base_tasks)?;
    let (latest, remote_priority) = master_priority(&remote_tasks)?;
    if before.uid != latest.uid {
        return Err(Error::Ambiguous);
    }
    if base_priority == local || remote_priority == local {
        return Ok(PriorityMerge::KeepRemote(remote.to_vec()));
    }
    if base_priority == remote_priority {
        return Ok(PriorityMerge::Merged(replace_master_priority(
            remote, local,
        )?));
    }
    Ok(PriorityMerge::Conflict {
        base: base_priority,
        local,
        remote: remote_priority,
    })
}

/// Apply completion to one non-recurring master while retaining other wire data.
/// `completed_at` is fixed by the caller so retries can reuse the same bytes.
pub fn replace_master_completion(
    original: &[u8],
    completed_at: Option<DateTime<Utc>>,
) -> Result<Vec<u8>, Error> {
    let parsed = parse_resource(original)?;
    let masters: Vec<_> = parsed
        .iter()
        .filter(|task| task.recurrence_id.is_none())
        .collect();
    if masters.len() != 1
        || masters[0].recurrence_rule.is_some()
        || masters[0].has_recurrence_dates
        || parsed.len() != 1
    {
        return Err(Error::Ambiguous);
    }
    if completed_at.is_some_and(|date| !(0..=9999).contains(&date.year())) {
        return Err(Error::Invalid);
    }
    let timestamp = completed_at.map(|date| date.format("%Y%m%dT%H%M%SZ").to_string());
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        || tree.components::<VTODO>().count() != 1
    {
        return Err(Error::Ambiguous);
    }
    let master = tree
        .items
        .iter_mut()
        .find_map(|item| match item {
            IcalItem::Component(child)
                if child
                    .begin
                    .as_ref()
                    .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
                    && child.prop::<RECURRENCE_ID>().is_none() =>
            {
                Some(child)
            }
            _ => None,
        })
        .ok_or(Error::Ambiguous)?;
    let names = ["STATUS", "PERCENT-COMPLETE", "COMPLETED"];
    if master.items.iter().any(|item| matches!(item, IcalItem::Prop(line) if names.iter().any(|name| line.name.get().eq_ignore_ascii_case(name)) && !line.params.is_empty())) { return Err(Error::Ambiguous); }
    master.items.retain(|item| !matches!(item, IcalItem::Prop(line) if names.iter().any(|name| line.name.get().eq_ignore_ascii_case(name))));
    match timestamp.as_deref() {
        Some(timestamp) => {
            master.push_line(IcalLine::text("STATUS", "COMPLETED"));
            master.push_line(IcalLine::text("PERCENT-COMPLETE", "100"));
            master.push_line(IcalLine::text("COMPLETED", timestamp));
        }
        None => {
            master.push_line(IcalLine::text("STATUS", "NEEDS-ACTION"));
            master.push_line(IcalLine::text("PERCENT-COMPLETE", "0"));
        }
    }
    Ok(tree.to_bytes())
}

/// Three-way comparison includes all completion fields so a server-side
/// progress edit is not silently overwritten by an offline completion change.
pub fn merge_master_completion(
    base: &[u8],
    completed_at: Option<DateTime<Utc>>,
    remote: &[u8],
) -> Result<CompletionMerge, Error> {
    let base_tasks = parse_resource(base)?;
    let remote_tasks = parse_resource(remote)?;
    if base_tasks.len() != 1
        || remote_tasks.len() != 1
        || base_tasks[0].recurrence_id.is_some()
        || remote_tasks[0].recurrence_id.is_some()
        || base_tasks[0].recurrence_rule.is_some()
        || remote_tasks[0].recurrence_rule.is_some()
        || base_tasks[0].has_recurrence_dates
        || remote_tasks[0].has_recurrence_dates
        || base_tasks[0].uid != remote_tasks[0].uid
    {
        return Err(Error::Ambiguous);
    }
    // Validate both inputs for lossless, unambiguous future edits.
    replace_master_completion(base, completed_at)?;
    let edited = replace_master_completion(remote, completed_at)?;
    let before = &base_tasks[0];
    let latest = &remote_tasks[0];
    let fields = |task: &Todo| {
        (
            task.status.clone(),
            task.percent_complete.clone(),
            task.completed_at.clone(),
        )
    };
    if fields(before) == fields(latest) {
        return Ok(CompletionMerge::Merged(edited));
    }
    let status = latest.status.as_deref();
    let percent = latest
        .percent_complete
        .as_ref()
        .map(|value| value.value.as_str());
    let already_applied = if completed_at.is_some() {
        status == Some("COMPLETED") && percent == Some("100") && latest.completed_at.is_some()
    } else {
        status == Some("NEEDS-ACTION") && percent == Some("0") && latest.completed_at.is_none()
    };
    if already_applied {
        Ok(CompletionMerge::KeepRemote(remote.to_vec()))
    } else {
        Ok(CompletionMerge::Conflict)
    }
}

/// Compare one local summary edit against the original and latest remote
/// resource. The caller must still use the latest remote ETag for a PUT.
pub fn merge_master_summary(
    base: &[u8],
    local: &str,
    remote: &[u8],
) -> Result<SummaryMerge, Error> {
    if local.trim().is_empty()
        || local
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Error::Invalid);
    }
    for data in [base, remote] {
        let tree = IcalCst::parse(data).map_err(|_| Error::Invalid)?;
        if tree.to_bytes() != data
            || !tree
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        {
            return Err(Error::Ambiguous);
        }
    }
    let base_tasks = parse_resource(base)?;
    let remote_tasks = parse_resource(remote)?;
    let master = |tasks: Vec<Todo>| -> Result<Todo, Error> {
        let mut masters = tasks
            .into_iter()
            .filter(|task| task.recurrence_id.is_none());
        let first = masters.next().ok_or(Error::Ambiguous)?;
        if masters.next().is_some() {
            return Err(Error::Ambiguous);
        }
        Ok(first)
    };
    let before = master(base_tasks)?;
    let latest = master(remote_tasks)?;
    if before.uid != latest.uid {
        return Err(Error::Ambiguous);
    }
    if before.summary.as_deref() == Some(local) || latest.summary.as_deref() == Some(local) {
        return Ok(SummaryMerge::KeepRemote(remote.to_vec()));
    }
    if before.summary == latest.summary {
        return Ok(SummaryMerge::Merged(replace_master_summary(remote, local)?));
    }
    Ok(SummaryMerge::Conflict {
        base: before.summary,
        local: local.to_owned(),
        remote: latest.summary,
    })
}

/// Merge a description edit without discarding independent remote properties.
pub fn merge_master_description(
    base: &[u8],
    local: &str,
    remote: &[u8],
) -> Result<DescriptionMerge, Error> {
    validate_description(local)?;
    for data in [base, remote] {
        let tree = IcalCst::parse(data).map_err(|_| Error::Invalid)?;
        if tree.to_bytes() != data
            || !tree
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        {
            return Err(Error::Ambiguous);
        }
    }
    let master = |data: &[u8]| -> Result<Todo, Error> {
        let mut masters = parse_resource(data)?
            .into_iter()
            .filter(|task| task.recurrence_id.is_none());
        let first = masters.next().ok_or(Error::Ambiguous)?;
        if masters.next().is_some() {
            return Err(Error::Ambiguous);
        }
        Ok(first)
    };
    let before = master(base)?;
    let latest = master(remote)?;
    if before.uid != latest.uid {
        return Err(Error::Ambiguous);
    }
    let before_text = before.description.as_deref().unwrap_or("");
    let latest_text = latest.description.as_deref().unwrap_or("");
    if before_text == local || latest_text == local {
        return Ok(DescriptionMerge::KeepRemote(remote.to_vec()));
    }
    if before_text == latest_text {
        return Ok(DescriptionMerge::Merged(replace_master_description(
            remote, local,
        )?));
    }
    Ok(DescriptionMerge::Conflict {
        base: before.description,
        local: local.to_owned(),
        remote: latest.description,
    })
}

fn validate_description(value: &str) -> Result<(), Error> {
    if value.len() > 262_144
        || value
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// A new locally created task. A clock value is supplied by the caller so
/// retries can reuse the same timestamp and payload.
pub struct NewTask<'a> {
    pub uid: &'a str,
    pub summary: &'a str,
    pub timestamp: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub priority: u8,
    pub due_date: Option<chrono::NaiveDate>,
    pub recurrence_rule: Option<&'a str>,
    pub description: &'a str,
    pub parent_uid: Option<&'a str>,
}

/// Serialize only newly created tasks. Never use this to rewrite a remote
/// resource: doing so would discard properties not represented here.
pub fn serialize_new_task(task: &NewTask<'_>) -> Result<Vec<u8>, Error> {
    validate_description(task.description)?;
    if let Some(rule) = task.recurrence_rule {
        let count = rule
            .strip_prefix("FREQ=DAILY;COUNT=")
            .or_else(|| rule.strip_prefix("FREQ=WEEKLY;COUNT="))
            .or_else(|| rule.strip_prefix("FREQ=MONTHLY;COUNT="))
            .or_else(|| rule.strip_prefix("FREQ=YEARLY;COUNT="))
            .ok_or(Error::Invalid)?;
        let n = count.parse::<u32>().map_err(|_| Error::Invalid)?;
        if n == 0
            || n.to_string() != count
            || task.due_date.is_none()
            || task.completed_at.is_some()
        {
            return Err(Error::Invalid);
        }
    }
    if task
        .parent_uid
        .is_some_and(|uid| uid.is_empty() || uid == task.uid || uid.chars().any(|c| c.is_control()))
    {
        return Err(Error::Invalid);
    }
    if task.priority > 9
        || task.uid.trim().is_empty()
        || task.summary.trim().is_empty()
        || task.uid.chars().any(|c| c.is_control())
        || task
            .summary
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Error::Invalid);
    }
    let mut todo = CalendarTodo::with_uid(task.uid);
    todo.summary(task.summary).timestamp(task.timestamp);
    if !task.description.is_empty() {
        todo.description(task.description);
    }
    if let Some(parent_uid) = task.parent_uid {
        let mut relation = icalendar::Property::new("RELATED-TO", parent_uid);
        relation.add_parameter("RELTYPE", "PARENT");
        todo.append_property(relation);
    }
    if let Some(due_date) = task.due_date {
        todo.due(due_date);
        if let Some(rule) = task.recurrence_rule {
            let mut start =
                icalendar::Property::new("DTSTART", due_date.format("%Y%m%d").to_string());
            start.add_parameter("VALUE", "DATE");
            todo.append_property(start);
            todo.append_property(icalendar::Property::new("RRULE", rule));
        }
    }
    if task.priority != 0 {
        todo.priority(u32::from(task.priority));
    }
    if let Some(completed_at) = task.completed_at {
        todo.completed(completed_at)
            .percent_complete(100)
            .status(TodoStatus::Completed);
    }
    let mut calendar = Calendar::new();
    calendar.push(todo);
    Ok(calendar.to_string().into_bytes())
}

/// Additional fields of a newly created task.
pub struct NewTaskDetails<'a> {
    pub start_date: Option<&'a str>,
    pub status: &'a str,
    pub percent: u8,
    pub location: &'a str,
    pub categories: Vec<String>,
    pub url: &'a str,
    pub class: &'a str,
}

/// Serialize a new task and its additional fields using the caller's fixed timestamps.
pub fn serialize_new_task_with_details(
    task: &NewTask<'_>,
    details: &NewTaskDetails<'_>,
) -> Result<Vec<u8>, Error> {
    // Validate the recurrence using the original serializer before editing.
    serialize_new_task(task)?;
    if !["NEEDS-ACTION", "IN-PROCESS", "COMPLETED", "CANCELLED"].contains(&details.status)
        || details.percent > 100
        || (details.status == "COMPLETED") != (details.percent == 100)
        || (details.status == "COMPLETED") != task.completed_at.is_some()
    {
        return Err(Error::Invalid);
    }
    let base = NewTask {
        uid: task.uid,
        summary: task.summary,
        timestamp: task.timestamp,
        completed_at: task.completed_at,
        priority: task.priority,
        due_date: task.due_date,
        recurrence_rule: None,
        description: task.description,
        parent_uid: task.parent_uid,
    };
    let mut body = serialize_new_task(&base)?;
    let start = details.start_date.map(str::to_owned).or_else(|| {
        if task.recurrence_rule.is_some() {
            task.due_date.map(|d| d.format("%Y-%m-%d").to_string())
        } else {
            None
        }
    });
    for edit in [
        TaskEdit::Start(start),
        TaskEdit::Location(details.location.to_owned()),
        TaskEdit::Categories(details.categories.clone()),
        TaskEdit::Url(details.url.to_owned()),
    ] {
        body = edit_task(&body, &edit)?;
    }
    if !details.class.is_empty() {
        body = edit_task(&body, &TaskEdit::Class(details.class.to_owned()))?;
    }
    let mut tree = IcalCst::parse(&body).map_err(|_| Error::Invalid)?;
    let todo = tree
        .items
        .iter_mut()
        .find_map(|item| match item {
            IcalItem::Component(c)
                if c.begin
                    .as_ref()
                    .is_some_and(|l| l.raw_value_str().eq_ignore_ascii_case("VTODO")) =>
            {
                Some(c)
            }
            _ => None,
        })
        .ok_or(Error::Invalid)?;
    todo.items.retain(|i| !matches!(i, IcalItem::Prop(l) if l.name.get().eq_ignore_ascii_case("STATUS") || l.name.get().eq_ignore_ascii_case("PERCENT-COMPLETE")));
    if details.status != "NEEDS-ACTION" || details.percent != 0 {
        todo.push_line(IcalLine::text("STATUS", details.status));
        todo.push_line(IcalLine::text(
            "PERCENT-COMPLETE",
            details.percent.to_string(),
        ));
    }
    if let Some(rule) = task.recurrence_rule {
        todo.push_line(IcalLine::text("RRULE", rule));
    }
    Ok(tree.to_bytes())
}

/// Edit the master VTODO summary while retaining all unrelated wire bytes.
/// A conditional write and conflict check are still required before upload.
pub fn replace_master_summary(original: &[u8], summary: &str) -> Result<Vec<u8>, Error> {
    if summary.trim().is_empty()
        || summary
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Error::Invalid);
    }
    // Validate known singleton properties and task identities before editing.
    let parsed = parse_resource(original)?;
    if parsed
        .iter()
        .filter(|task| task.recurrence_id.is_none())
        .count()
        != 1
    {
        return Err(Error::Ambiguous);
    }
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
    {
        return Err(Error::Ambiguous);
    }
    if tree.components::<VTODO>().count() != parsed.len() {
        return Err(Error::Ambiguous);
    }
    let mut master = None;
    for item in &mut tree.items {
        if let IcalItem::Component(child) = item
            && child
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
            && child.prop::<RECURRENCE_ID>().is_none()
        {
            if master.is_some() {
                return Err(Error::Ambiguous);
            }
            master = Some(child);
        }
    }
    let master = master.ok_or(Error::Ambiguous)?;
    // Parameters such as ALTREP can carry semantics that an edit must not silently invalidate.
    if master.items.iter().any(|item| matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("SUMMARY") && !line.params.is_empty())) { return Err(Error::Ambiguous); }
    if master.prop::<SUMMARY>().is_none() {
        master.push_line(IcalLine::text("SUMMARY", ""));
    }
    master
        .prop_mut::<SUMMARY>()
        .ok_or(Error::Invalid)?
        .set_text(summary);
    Ok(tree.to_bytes())
}

/// Change only the master DESCRIPTION, preserving all other wire data.
/// Empty text removes the property. Parameterized descriptions are read-only.
pub fn replace_master_description(original: &[u8], description: &str) -> Result<Vec<u8>, Error> {
    validate_description(description)?;
    let parsed = parse_resource(original)?;
    if parsed
        .iter()
        .filter(|task| task.recurrence_id.is_none())
        .count()
        != 1
    {
        return Err(Error::Ambiguous);
    }
    let mut tree = IcalCst::parse(original).map_err(|_| Error::Invalid)?;
    if tree.to_bytes() != original
        || !tree
            .begin
            .as_ref()
            .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VCALENDAR"))
        || tree.components::<VTODO>().count() != parsed.len()
    {
        return Err(Error::Ambiguous);
    }
    let mut master = None;
    for item in &mut tree.items {
        if let IcalItem::Component(child) = item
            && child
                .begin
                .as_ref()
                .is_some_and(|line| line.raw_value_str().eq_ignore_ascii_case("VTODO"))
            && child.prop::<RECURRENCE_ID>().is_none()
        {
            if master.is_some() {
                return Err(Error::Ambiguous);
            }
            master = Some(child);
        }
    }
    let master = master.ok_or(Error::Ambiguous)?;
    if master.items.iter().any(|item| matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("DESCRIPTION") && !line.params.is_empty())) { return Err(Error::Ambiguous); }
    if description.is_empty() {
        master.items.retain(|item| !matches!(item, IcalItem::Prop(line) if line.name.get().eq_ignore_ascii_case("DESCRIPTION")));
    } else {
        if master.prop::<DESCRIPTION>().is_none() {
            master.push_line(IcalLine::text("DESCRIPTION", ""));
        }
        master
            .prop_mut::<DESCRIPTION>()
            .ok_or(Error::Invalid)?
            .set_text(description);
    }
    Ok(tree.to_bytes())
}

/// Extracts VTODO components without interpreting timezone, recurrence or alarm semantics.
/// Multiple components with the same UID and distinct RECURRENCE-ID are retained.
pub fn parse_resource(bytes: &[u8]) -> Result<Vec<Todo>, Error> {
    if bytes.is_empty() || bytes.len() > 4 * 1024 * 1024 || std::str::from_utf8(bytes).is_err() {
        return Err(Error::Invalid);
    }
    let mut parser = IcalParser::new(Cursor::new(bytes));
    let calendar = parser
        .next()
        .ok_or(Error::Invalid)?
        .map_err(|_| Error::Invalid)?;
    if parser.next().is_some()
        || !calendar.events.is_empty()
        || !calendar.journals.is_empty()
        || !calendar.free_busys.is_empty()
        || calendar.todos.is_empty()
    {
        return Err(Error::Ambiguous);
    }
    let mut result = Vec::new();
    let mut identities = HashSet::new();
    let mut resource_uid: Option<String> = None;
    for todo in calendar.todos {
        let uid = single(&todo.properties, "UID")?
            .and_then(|p| p.value.as_deref())
            .filter(|v| !v.is_empty())
            .ok_or(Error::Invalid)?;
        let uid = unescape_text(uid)?;
        if resource_uid.as_ref().is_some_and(|prior| prior != &uid) {
            return Err(Error::Ambiguous);
        }
        resource_uid = Some(uid.clone());
        let recurrence_id = raw(single(&todo.properties, "RECURRENCE-ID")?)?;
        let key = recurrence_id
            .as_ref()
            .map(|r| (r.value.clone(), r.parameters.clone()));
        if !identities.insert(key) {
            return Err(Error::Ambiguous);
        }
        let mut categories = Vec::new();
        let mut parent_uids = Vec::new();
        for property in &todo.properties {
            if property.name.eq_ignore_ascii_case("CATEGORIES")
                && let Some(value) = text(Some(property))?
            {
                categories.push(value);
            }
            if property.name.eq_ignore_ascii_case("RELATED-TO") {
                let relation = property.params.as_ref().and_then(|params| {
                    params
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("RELTYPE"))
                });
                let is_parent = relation.is_none_or(|(_, values)| {
                    values.len() == 1 && values[0].eq_ignore_ascii_case("PARENT")
                });
                if is_parent && let Some(value) = text(Some(property))? {
                    parent_uids.push(value);
                }
            }
        }
        result.push(Todo {
            uid,
            recurrence_id,
            summary: text(single(&todo.properties, "SUMMARY")?)?,
            description: text(single(&todo.properties, "DESCRIPTION")?)?,
            status: single(&todo.properties, "STATUS")?.and_then(|p| p.value.clone()),
            completed_at: raw(single(&todo.properties, "COMPLETED")?)?,
            percent_complete: raw(single(&todo.properties, "PERCENT-COMPLETE")?)?,
            priority: raw(single(&todo.properties, "PRIORITY")?)?,
            location: text(single(&todo.properties, "LOCATION")?)?,
            url: raw(single(&todo.properties, "URL")?)?,
            class: single(&todo.properties, "CLASS")?.and_then(|p| p.value.clone()),
            categories,
            parent_uids,
            due: raw(single(&todo.properties, "DUE")?)?,
            start: raw(single(&todo.properties, "DTSTART")?)?,
            recurrence_rule: single(&todo.properties, "RRULE")?.and_then(|p| p.value.clone()),
            has_recurrence_dates: todo.properties.iter().any(|property| {
                property.name.eq_ignore_ascii_case("RDATE")
                    || property.name.eq_ignore_ascii_case("EXDATE")
                    || property.name.eq_ignore_ascii_case("EXRULE")
            }),
            alarms: todo.alarms.len(),
        });
    }
    Ok(result)
}

fn single<'a>(properties: &'a [Property], name: &str) -> Result<Option<&'a Property>, Error> {
    let mut matches = properties
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(name));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(Error::Ambiguous);
    }
    Ok(first)
}

fn raw(property: Option<&Property>) -> Result<Option<RawValue>, Error> {
    property
        .map(|p| {
            Ok(RawValue {
                value: p.value.clone().ok_or(Error::Invalid)?,
                parameters: p.params.clone().unwrap_or_default(),
            })
        })
        .transpose()
}

fn text(property: Option<&Property>) -> Result<Option<String>, Error> {
    property
        .map(|p| unescape_text(p.value.as_deref().unwrap_or("")))
        .transpose()
}

fn unescape_text(value: &str) -> Result<String, Error> {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => result.push('\n'),
            Some(c @ ('\\' | ';' | ',')) => result.push(c),
            _ => return Err(Error::Invalid),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_reminder_preserves_unrelated_alarms_and_refuses_modified_owned_alarm() {
        use chrono::TimeZone;
        let original = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Other\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let at = chrono::Utc
            .with_ymd_and_hms(2026, 12, 31, 12, 0, 0)
            .unwrap();
        let added = super::replace_server_reminder(original, Some(at)).unwrap();
        assert_eq!(super::server_reminder(&added).unwrap(), Some(at));
        assert_eq!(super::parse_resource(&added).unwrap()[0].alarms, 2);
        assert!(
            String::from_utf8_lossy(&added).contains("TRIGGER;VALUE=DATE-TIME:20261231T120000Z")
        );
        let later = at + chrono::Duration::hours(2);
        let replaced = super::replace_server_reminder(&added, Some(later)).unwrap();
        assert!(
            String::from_utf8_lossy(&replaced).contains("TRIGGER;VALUE=DATE-TIME:20261231T140000Z")
        );
        assert!(
            String::from_utf8_lossy(&replaced).contains("DESCRIPTION:Other\r\nTRIGGER:-PT15M\r\n")
        );
        let removed = super::replace_server_reminder(&replaced, None).unwrap();
        assert_eq!(super::server_reminder(&removed).unwrap(), None);
        assert_eq!(removed, original);
        let changed = String::from_utf8(added)
            .unwrap()
            .replace("DESCRIPTION:Task reminder", "DESCRIPTION:Changed elsewhere");
        assert!(super::replace_server_reminder(changed.as_bytes(), None).is_err());
    }
    use super::*;

    #[test]
    fn priority_merge_preserves_server_changes_exceptions_and_alarm() {
        let base = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nPRIORITY:3\r\nRRULE:FREQ=DAILY\r\nX-KEEP:original\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:alert\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nBEGIN:VTODO\r\nUID:one\r\nRECURRENCE-ID:20261216T090000Z\r\nPRIORITY:9\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let remote = String::from_utf8(base.to_vec())
            .unwrap()
            .replace("X-KEEP:original", "X-KEEP:remote");
        let PriorityMerge::Merged(merged) =
            merge_master_priority(base, 1, remote.as_bytes()).unwrap()
        else {
            panic!("expected merge")
        };
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("PRIORITY:1\r\n"));
        assert!(text.contains("RECURRENCE-ID:20261216T090000Z\r\nPRIORITY:9\r\n"));
        assert!(text.contains("X-KEEP:remote\r\n"));
        assert!(text.contains("BEGIN:VALARM\r\n"));
        let changed = remote.replace("PRIORITY:3", "PRIORITY:5");
        assert_eq!(
            merge_master_priority(base, 1, changed.as_bytes()).unwrap(),
            PriorityMerge::Conflict {
                base: 3,
                local: 1,
                remote: 5
            }
        );
        assert_eq!(
            merge_master_priority(base, 5, changed.as_bytes()).unwrap(),
            PriorityMerge::KeepRemote(changed.into_bytes())
        );
    }

    #[test]
    fn priority_edit_rejects_ambiguous_values_and_parameters() {
        let base = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nPRIORITY:3\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        for line in [
            "PRIORITY:10",
            "PRIORITY;X-KEEP=YES:3",
            "PRIORITY:3\r\nPRIORITY:4",
        ] {
            let invalid = base.replace("PRIORITY:3", line);
            assert!(replace_master_priority(invalid.as_bytes(), 1).is_err());
        }
        assert!(replace_master_priority(base.as_bytes(), 10).is_err());
        let other = base.replace("UID:one", "UID:other");
        assert!(merge_master_priority(base.as_bytes(), 1, other.as_bytes()).is_err());
        let absent = base.replace("PRIORITY:3\r\n", "");
        assert!(
            String::from_utf8(replace_master_priority(absent.as_bytes(), 5).unwrap())
                .unwrap()
                .contains("PRIORITY:5\r\n")
        );
    }

    #[test]
    fn completion_edits_preserve_unrelated_wire_data_and_detect_progress_conflicts() {
        use chrono::TimeZone;
        let base = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Hello\r\nSTATUS:IN-PROCESS\r\nPERCENT-COMPLETE:20\r\nX-KEEP:opaque\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:alert\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let when = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let edited = replace_master_completion(base, Some(when)).unwrap();
        let text = std::str::from_utf8(&edited).unwrap();
        assert!(text.contains("STATUS:COMPLETED\r\n"));
        assert!(text.contains("PERCENT-COMPLETE:100\r\n"));
        assert!(text.contains("COMPLETED:20261216T120000Z\r\n"));
        // New completion properties are inserted before VALARM. Compare every
        // unrelated line byte-for-byte rather than requiring adjacency.
        let unrelated = |bytes: &[u8]| {
            bytes
                .split_inclusive(|byte| *byte == b'\n')
                .filter(|line| {
                    ![b"STATUS:".as_slice(), b"PERCENT-COMPLETE:", b"COMPLETED:"]
                        .iter()
                        .any(|prefix| line.starts_with(prefix))
                })
                .flatten()
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(unrelated(&edited), unrelated(base));
        assert_eq!(parse_resource(&edited).unwrap()[0].alarms, 1);
        let remote = String::from_utf8(base.to_vec())
            .unwrap()
            .replace("X-KEEP:opaque", "X-KEEP:remote");
        let CompletionMerge::Merged(merged) =
            merge_master_completion(base, Some(when), remote.as_bytes()).unwrap()
        else {
            panic!("expected merge")
        };
        assert!(String::from_utf8(merged).unwrap().contains("X-KEEP:remote"));
        let changed = remote.replace("PERCENT-COMPLETE:20", "PERCENT-COMPLETE:40");
        assert_eq!(
            merge_master_completion(base, Some(when), changed.as_bytes()).unwrap(),
            CompletionMerge::Conflict
        );
        let reopened = replace_master_completion(&edited, None).unwrap();
        let reopened = String::from_utf8(reopened).unwrap();
        assert!(reopened.contains("STATUS:NEEDS-ACTION\r\n"));
        assert!(reopened.contains("PERCENT-COMPLETE:0\r\n"));
        assert!(!reopened.contains("COMPLETED:20261216T120000Z"));
    }

    #[test]
    fn completion_rejects_recurrence_duplicate_or_parameterized_properties() {
        let recurring = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nRRULE:FREQ=DAILY\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let duplicate = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nPERCENT-COMPLETE:10\r\nPERCENT-COMPLETE:20\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let parameterized = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nSTATUS;X-KEEP=YES:IN-PROCESS\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let rdate = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nRDATE:20261216T120000Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let exrule = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nEXRULE:FREQ=DAILY\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(parse_resource(exrule).unwrap()[0].has_recurrence_dates);
        for data in [
            recurring.as_slice(),
            duplicate.as_slice(),
            parameterized.as_slice(),
            rdate.as_slice(),
            exrule.as_slice(),
        ] {
            assert!(replace_master_completion(data, None).is_err());
        }
    }

    #[test]
    fn monthly_and_yearly_skip_invalid_dates_without_counting_them() {
        let body = |start: &str, freq: &str| {
            format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nDTSTART;VALUE=DATE:{start}\r\nRRULE:FREQ={freq};COUNT=3\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
            )
        };
        let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let monthly = body("20260131", "MONTHLY");
        assert_eq!(
            next_simple_occurrence(monthly.as_bytes(), date(2026, 2, 1)).unwrap(),
            Some(date(2026, 3, 31))
        );
        assert_eq!(
            next_simple_occurrence(monthly.as_bytes(), date(2026, 4, 1)).unwrap(),
            Some(date(2026, 5, 31))
        );
        assert_eq!(
            next_simple_occurrence(monthly.as_bytes(), date(2026, 6, 1)).unwrap(),
            None
        );
        let yearly = body("20240229", "YEARLY");
        assert_eq!(
            next_simple_occurrence(yearly.as_bytes(), date(2025, 1, 1)).unwrap(),
            Some(date(2028, 2, 29))
        );
        assert_eq!(
            next_simple_occurrence(yearly.as_bytes(), date(2032, 3, 1)).unwrap(),
            None
        );
    }

    #[test]
    fn simple_occurrences_respect_count_and_reject_exceptions() {
        let body = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nDTSTART;VALUE=DATE:20261224\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let date = |day| chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        assert_eq!(
            next_simple_occurrence(body, date(24)).unwrap(),
            Some(date(24))
        );
        assert_eq!(
            next_simple_occurrence(body, date(25)).unwrap(),
            Some(date(31))
        );
        assert_eq!(
            next_simple_occurrence(body, chrono::NaiveDate::from_ymd_opt(2027, 1, 8).unwrap())
                .unwrap(),
            None
        );
        let exception = String::from_utf8(body.to_vec())
            .unwrap()
            .replace("RRULE:", "EXDATE;VALUE=DATE:20261231\r\nRRULE:");
        assert!(next_simple_occurrence(exception.as_bytes(), date(25)).is_err());
        let unsupported = String::from_utf8(body.to_vec())
            .unwrap()
            .replace("COUNT=3", "COUNT=3;BYDAY=MO");
        assert!(next_simple_occurrence(unsupported.as_bytes(), date(25)).is_err());
        let daily = String::from_utf8(body.to_vec())
            .unwrap()
            .replace("WEEKLY", "DAILY");
        assert_eq!(
            next_simple_occurrence(daily.as_bytes(), date(25)).unwrap(),
            Some(date(25))
        );
        let detached = String::from_utf8(body.to_vec()).unwrap().replace("END:VCALENDAR", "BEGIN:VTODO\r\nUID:a\r\nRECURRENCE-ID;VALUE=DATE:20261231\r\nEND:VTODO\r\nEND:VCALENDAR");
        assert!(next_simple_occurrence(detached.as_bytes(), date(25)).is_err());
    }

    #[test]
    fn reads_unicode_escaped_text_and_recurrence_exceptions() {
        let input = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VTODO\r\nUID:one\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:کار\\, one\r\nDESCRIPTION:first\\nsecond\r\nDUE;TZID=Europe/Paris:20261216T090000\r\nRRULE:FREQ=DAILY\r\nX-UNKNOWN:kept elsewhere\r\nEND:VTODO\r\nBEGIN:VTODO\r\nUID:one\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID;VALUE=DATE:20261217\r\nSUMMARY:exception\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".as_bytes();
        let result = parse_resource(input).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].summary.as_deref(), Some("کار, one"));
        assert_eq!(result[0].description.as_deref(), Some("first\nsecond"));
        assert_eq!(result[0].due.as_ref().unwrap().parameters[0].0, "TZID");
        assert!(result[1].recurrence_id.is_some());
    }

    #[test]
    fn rejects_duplicate_singletons_and_distinct_uids() {
        let duplicate =
            b"BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:a\r\nUID:b\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(matches!(parse_resource(duplicate), Err(Error::Ambiguous)));
        let multiple = b"BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:a\r\nEND:VTODO\r\nBEGIN:VTODO\r\nUID:b\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(matches!(parse_resource(multiple), Err(Error::Ambiguous)));
    }

    #[test]
    fn new_task_serialization_round_trips_unicode_escaping_and_long_lines() {
        use chrono::TimeZone;
        let summary = format!("{}\nline, two; slash \\", "کار".repeat(55));
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let task = NewTask {
            uid: "uuid-example",
            summary: &summary,
            timestamp: stamp,
            completed_at: Some(stamp),
            priority: 1,
            due_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 31),
            recurrence_rule: None,
            description: "یادداشت\nsecond line",
            parent_uid: Some("parent-example"),
        };
        let encoded = serialize_new_task(&task).unwrap();
        assert_eq!(encoded, serialize_new_task(&task).unwrap());
        let text = std::str::from_utf8(&encoded).unwrap();
        assert!(text.contains("DTSTAMP:20261216T120000Z\r\n"));
        assert!(text.contains("COMPLETED:20261216T120000Z\r\n"));
        assert!(text.contains("RELATED-TO;RELTYPE=PARENT:parent-example\r\n"));
        assert!(text.split("\r\n").all(|line| line.len() <= 75));
        let parsed = parse_resource(&encoded).unwrap();
        assert_eq!(parsed[0].uid, "uuid-example");
        assert_eq!(parsed[0].summary.as_deref(), Some(summary.as_str()));
        assert_eq!(parsed[0].status.as_deref(), Some("COMPLETED"));
        assert_eq!(parsed[0].priority.as_ref().unwrap().value, "1");
        assert_eq!(
            parsed[0].description.as_deref(),
            Some("یادداشت\nsecond line")
        );
        assert_eq!(parsed[0].due.as_ref().unwrap().value, "20261231");
        assert!(
            parsed[0]
                .due
                .as_ref()
                .unwrap()
                .parameters
                .iter()
                .any(|(key, values)| key == "VALUE" && values.iter().any(|v| v == "DATE"))
        );
    }

    #[test]
    fn new_recurring_task_round_trips_rule_and_start() {
        use chrono::TimeZone;
        let task = NewTask {
            uid: "a",
            summary: "Repeat",
            timestamp: Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap(),
            completed_at: None,
            priority: 0,
            due_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 24),
            recurrence_rule: Some("FREQ=WEEKLY;COUNT=3"),
            description: "",
            parent_uid: None,
        };
        let body = serialize_new_task(&task).unwrap();
        assert_eq!(
            parse_resource(&body).unwrap()[0].recurrence_rule.as_deref(),
            task.recurrence_rule
        );
        assert_eq!(
            next_simple_occurrence(
                &body,
                chrono::NaiveDate::from_ymd_opt(2026, 12, 25).unwrap()
            )
            .unwrap(),
            chrono::NaiveDate::from_ymd_opt(2026, 12, 31)
        );
    }

    #[test]
    fn rejects_invalid_control_characters_in_new_task() {
        use chrono::TimeZone;
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let task = NewTask {
            uid: "id",
            summary: "bad\r\nEND:VTODO",
            timestamp: stamp,
            completed_at: None,
            priority: 0,
            due_date: None,
            recurrence_rule: None,
            description: "",
            parent_uid: None,
        };
        assert!(matches!(serialize_new_task(&task), Err(Error::Invalid)));
    }

    #[test]
    fn due_date_merge_preserves_remote_changes_and_detects_conflicts() {
        let base = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nDTSTART;VALUE=DATE:20261201\r\nDUE;VALUE=DATE:20261210\r\nX-KEEP:yes\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let remote = String::from_utf8(base.to_vec())
            .unwrap()
            .replace("SUMMARY:base", "SUMMARY:remote");
        let due = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let DueDateMerge::Merged(merged) =
            merge_master_due_date(base, Some(due), remote.as_bytes()).unwrap()
        else {
            panic!("expected merge")
        };
        let text = std::str::from_utf8(&merged).unwrap();
        assert!(text.contains("SUMMARY:remote\r\n"));
        assert!(text.contains("DUE;VALUE=DATE:20261212\r\n"));
        assert!(text.contains("X-KEEP:yes\r\n"));
        let changed = remote.replace("20261210", "20261211");
        assert!(matches!(
            merge_master_due_date(base, Some(due), changed.as_bytes()).unwrap(),
            DueDateMerge::Conflict { .. }
        ));
        let removed = replace_master_due_date(&merged, None).unwrap();
        assert!(parse_resource(&removed).unwrap()[0].due.is_none());
        assert!(
            replace_master_due_date(base, chrono::NaiveDate::from_ymd_opt(2026, 11, 30)).is_err()
        );
    }

    #[test]
    fn due_date_edit_rejects_timed_or_extra_parameter_dates() {
        for due in [
            "DUE:20261210T120000Z",
            "DUE;TZID=Europe/Paris:20261210T120000",
            "DUE;VALUE=DATE;X-KEEP=YES:20261210",
        ] {
            let body = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\n{due}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
            );
            assert!(
                replace_master_due_date(
                    body.as_bytes(),
                    chrono::NaiveDate::from_ymd_opt(2026, 12, 12)
                )
                .is_err()
            );
        }
        let timed_start = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nDTSTART:20261201T120000Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(
            replace_master_due_date(timed_start, chrono::NaiveDate::from_ymd_opt(2026, 12, 12))
                .is_err()
        );
    }

    #[test]
    fn description_round_trip_and_merge_preserve_other_properties() {
        let base = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nDESCRIPTION:old\\nnotes\r\nX-KEEP:yes\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:alarm\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let text = "کار تازه\ncomma, semicolon; and slash \\";
        let remote = String::from_utf8(base.to_vec())
            .unwrap()
            .replace("SUMMARY:base", "SUMMARY:remote");
        let DescriptionMerge::Merged(merged) =
            merge_master_description(base, text, remote.as_bytes()).unwrap()
        else {
            panic!("expected merge")
        };
        let parsed = parse_resource(&merged).unwrap();
        assert_eq!(parsed[0].description.as_deref(), Some(text));
        assert_eq!(parsed[0].summary.as_deref(), Some("remote"));
        assert_eq!(parsed[0].alarms, 1);
        assert!(
            std::str::from_utf8(&merged)
                .unwrap()
                .contains("X-KEEP:yes\r\n")
        );
        let other = remote.replace("DESCRIPTION:old\\nnotes", "DESCRIPTION:server");
        assert!(matches!(
            merge_master_description(base, text, other.as_bytes()).unwrap(),
            DescriptionMerge::Conflict { .. }
        ));
        let cleared = replace_master_description(&merged, "").unwrap();
        assert!(parse_resource(&cleared).unwrap()[0].description.is_none());
        assert_eq!(parse_resource(&cleared).unwrap()[0].alarms, 1);
    }

    #[test]
    fn description_edit_rejects_parameters_and_control_characters() {
        let base = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nDESCRIPTION;ALTREP=\"https://example.test/\":text\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(replace_master_description(base, "new").is_err());
        let plain = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(replace_master_description(plain, "bad\r\nEND:VTODO").is_err());
    }

    #[test]
    fn edits_only_master_summary_preserving_unknown_data_and_exceptions() {
        let original = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nX-CALENDAR;X-OPT=KEEP:untouched\r\nBEGIN:VTIMEZONE\r\nTZID:Custom/Zone\r\nX-TZ:keep\r\nEND:VTIMEZONE\r\nBEGIN:VTODO\r\nUID:one\r\nDTSTAMP:20261216T120000Z\r\nSUMMARY:old\r\nX-UNKNOWN;X-ARG=VALUE:opaque\\,value\r\nRRULE:FREQ=DAILY\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:alarm\r\nTRIGGER:-PT15M\r\nX-ALARM:keep\r\nEND:VALARM\r\nEND:VTODO\r\nBEGIN:VTODO\r\nUID:one\r\nDTSTAMP:20261216T120000Z\r\nRECURRENCE-ID;VALUE=DATE:20261217\r\nSUMMARY:exception\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let edited = replace_master_summary(original.as_bytes(), "کار, new").unwrap();
        let expected = original.replace("SUMMARY:old\r\n", "SUMMARY:کار\\, new\r\n");
        assert_eq!(edited, expected.as_bytes());
        let tasks = parse_resource(&edited).unwrap();
        assert_eq!(tasks[0].summary.as_deref(), Some("کار, new"));
        assert_eq!(tasks[1].summary.as_deref(), Some("exception"));
        assert_eq!(tasks[0].alarms, 1);
    }

    #[test]
    fn rejects_ambiguous_master_or_parameterized_summary() {
        let param = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY;ALTREP=\"https://example.test/old\":old\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(matches!(
            replace_master_summary(param, "new"),
            Err(Error::Ambiguous)
        ));
        let duplicate = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:a\r\nSUMMARY:b\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert!(matches!(
            replace_master_summary(duplicate, "new"),
            Err(Error::Ambiguous)
        ));
    }

    #[test]
    fn inserts_missing_summary_without_losing_other_properties() {
        let original = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nX-KEEP:yes\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let result = replace_master_summary(original, "line one\nline two; ok").unwrap();
        let parsed = parse_resource(&result).unwrap();
        assert_eq!(parsed[0].summary.as_deref(), Some("line one\nline two; ok"));
        assert!(
            std::str::from_utf8(&result)
                .unwrap()
                .contains("X-KEEP:yes\r\n")
        );
    }

    #[test]
    fn three_way_summary_merge_preserves_remote_changes() {
        let base = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nX-SERVER:old\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let remote = base.replace("X-SERVER:old", "X-SERVER:new");
        let result = merge_master_summary(base.as_bytes(), "local", remote.as_bytes()).unwrap();
        let SummaryMerge::Merged(bytes) = result else {
            panic!("expected a merge");
        };
        assert_eq!(
            std::str::from_utf8(&bytes).unwrap(),
            remote.replace("SUMMARY:base", "SUMMARY:local")
        );
        let unchanged = merge_master_summary(base.as_bytes(), "base", remote.as_bytes()).unwrap();
        assert_eq!(unchanged, SummaryMerge::KeepRemote(remote.into_bytes()));
    }

    #[test]
    fn three_way_summary_merge_detects_conflicts_and_identity_changes() {
        let base = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let remote = base.replace("SUMMARY:base", "SUMMARY:remote");
        assert_eq!(
            merge_master_summary(base.as_bytes(), "local", remote.as_bytes()).unwrap(),
            SummaryMerge::Conflict {
                base: Some("base".into()),
                local: "local".into(),
                remote: Some("remote".into())
            }
        );
        assert_eq!(
            merge_master_summary(base.as_bytes(), "remote", remote.as_bytes()).unwrap(),
            SummaryMerge::KeepRemote(remote.as_bytes().to_vec())
        );
        let other = remote.replace("UID:one", "UID:other");
        assert!(matches!(
            merge_master_summary(base.as_bytes(), "local", other.as_bytes()),
            Err(Error::Ambiguous)
        ));
    }
}

#[cfg(test)]
mod task_edit_tests {
    use super::*;
    #[test]
    fn new_task_details_are_deterministic_and_preserve_progress() {
        let when = chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        let task = NewTask {
            uid: "a",
            summary: "task",
            timestamp: when,
            completed_at: None,
            priority: 0,
            due_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 31),
            recurrence_rule: Some("FREQ=DAILY;COUNT=3"),
            description: "",
            parent_uid: None,
        };
        let details = NewTaskDetails {
            start_date: Some("2026-12-25"),
            status: "IN-PROCESS",
            percent: 40,
            location: "here",
            categories: vec!["one".into(), "two".into()],
            url: "https://example.test/",
            class: "PRIVATE",
        };
        let body = serialize_new_task_with_details(&task, &details).unwrap();
        assert_eq!(
            body,
            serialize_new_task_with_details(&task, &details).unwrap()
        );
        let parsed = parse_resource(&body).unwrap();
        let t = &parsed[0];
        assert_eq!(t.start.as_ref().unwrap().value, "20261225");
        assert_eq!(t.status.as_deref(), Some("IN-PROCESS"));
        assert_eq!(t.percent_complete.as_ref().unwrap().value, "40");
        assert_eq!(t.categories, ["one", "two"]);
        assert_eq!(t.class.as_deref(), Some("PRIVATE"));
        assert!(t.recurrence_rule.is_some());
    }

    #[test]
    fn edits_fields_and_preserves_unknown_data() {
        let mut b = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nX-KEEP:yes\r\nRELATED-TO;RELTYPE=PARENT:old\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec();
        for edit in [
            TaskEdit::Parent(Some("new".into())),
            TaskEdit::Start(Some("2026-12-25".into())),
            TaskEdit::Location("somewhere".into()),
            TaskEdit::Categories(vec!["a".into(), "b".into()]),
            TaskEdit::Url("https://example.test/".into()),
            TaskEdit::Class("PRIVATE".into()),
            TaskEdit::Percent(40),
        ] {
            b = edit_task(&b, &edit).unwrap_or_else(|e| panic!("{edit:?}: {e:?}"));
        }
        let t = &parse_resource(&b).unwrap()[0];
        assert_eq!(t.parent_uids, ["new"]);
        assert_eq!(t.categories, ["a", "b"]);
        assert_eq!(t.class.as_deref(), Some("PRIVATE"));
        assert_eq!(t.status.as_deref(), Some("IN-PROCESS"));
        assert_eq!(t.percent_complete.as_ref().unwrap().value, "40");
        assert!(String::from_utf8_lossy(&b).contains("X-KEEP:yes"));
        let done = edit_task(&b, &TaskEdit::Percent(100)).unwrap();
        assert!(parse_resource(&done).unwrap()[0].completed_at.is_some());
        assert!(edit_task(&b, &TaskEdit::Start(Some("2026-02-30".into()))).is_err());
    }
}

//! Nextcloud Tasks desktop application.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod calendar;
mod cards;
mod collections;
mod drag;
mod properties;
mod sorting;
use collections::Collection;
mod filters;
mod release_client;
mod runtime;
mod startup;
mod status_settings;
mod updates;
use tasks_core::StatusDefinition;
#[cfg(windows)]
mod tray;
use calendar::{Field, date_field};
use gpui::Focusable;
use gpui::{
    App, Bounds, Context, Entity, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
    size,
};
use gpui_base::Button;
use gpui_base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::Arc,
};
use tasks_accounts::{PendingAccount, Progress};
use tasks_auth::{ServerUrl, read_password};
use tasks_caldav::CalDav;
use tasks_core::{
    Account, DeletionObservation, LocalReminder, Store, SummaryResolution, SyncConflict, Task,
    TaskFilter, TaskList,
};
use tasks_ical::Todo;
use zeroize::Zeroizing;

const BACKGROUND: u32 = 0x10141b;
const SIDEBAR: u32 = 0x181e29;
const SURFACE: u32 = 0x1e2633;
const FOREGROUND: u32 = 0xe7edf5;
const MUTED: u32 = 0x9caec2;
const ACCENT: u32 = 0x63acf7;
const PAGE_SIZE: u64 = 30;

fn palette(light: bool, color: u32) -> u32 {
    if !light {
        return color;
    }
    match color {
        BACKGROUND => 0xf5f7fa,
        SIDEBAR => 0xe9eef4,
        SURFACE => 0xffffff,
        FOREGROUND => 0x182535,
        MUTED => 0x52667c,
        ACCENT => 0x075dab,
        _ => color,
    }
}

const APP_TITLE: &str = "NextTasks";

fn light_theme(database_path: Option<&Path>) -> bool {
    database_path
        .and_then(Path::parent)
        .is_some_and(|dir| dir.join("light-theme").is_file())
}

fn shortcut(key: &gpui::Keystroke) -> Option<&str> {
    let m = key.modifiers;
    if !(m.control || (cfg!(target_os = "macos") && m.platform)) || m.alt || m.shift {
        return None;
    }
    match key.key.as_str() {
        "f" => Some("search"),
        "n" => Some("new"),
        "t" => Some("theme"),
        "b" => Some("sidebar"),
        _ => None,
    }
}

fn set_light_theme(database_path: &Path, light: bool) -> std::io::Result<()> {
    set_flag(database_path, "light-theme", light)
}

fn set_flag(database_path: &Path, name: &str, enabled: bool) -> std::io::Result<()> {
    let dir = database_path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Missing data directory")
    })?;
    let path = dir.join(name);
    if enabled {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
    } else {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod theme_tests {
    use super::*;

    #[test]
    fn preference_survives_reload_and_can_be_switched_back() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("tasks.sqlite3");
        assert!(!light_theme(Some(&database)));
        set_light_theme(&database, true).unwrap();
        assert!(light_theme(Some(&database)));
        set_light_theme(&database, false).unwrap();
        assert!(!light_theme(Some(&database)));
        set_light_theme(&database, false).unwrap();
        assert_eq!(palette(false, BACKGROUND), BACKGROUND);
        assert_ne!(palette(true, BACKGROUND), BACKGROUND);
    }

    #[test]
    fn shortcuts_require_the_primary_modifier_and_reject_shift() {
        assert_eq!(
            shortcut(&gpui::Keystroke::parse("ctrl-f").unwrap()),
            Some("search")
        );
        assert_eq!(
            shortcut(&gpui::Keystroke::parse("ctrl-n").unwrap()),
            Some("new")
        );
        assert_eq!(
            shortcut(&gpui::Keystroke::parse("ctrl-t").unwrap()),
            Some("theme")
        );
        assert_eq!(
            shortcut(&gpui::Keystroke::parse("ctrl-shift-f").unwrap()),
            None
        );
        assert_eq!(shortcut(&gpui::Keystroke::parse("f").unwrap()), None);
        assert_eq!(
            shortcut(&gpui::Keystroke::parse("ctrl-b").unwrap()),
            Some("sidebar")
        );
    }
}

#[derive(Default)]
struct Scheduler {
    cursor: usize,
    fetch_next: HashSet<String>,
}

impl Scheduler {
    fn next(&mut self, lists: &[String]) -> Option<(String, bool)> {
        if lists.is_empty() {
            return None;
        }
        let index = self.cursor % lists.len();
        self.cursor = (index + 1) % lists.len();
        let id = lists[index].clone();
        let sync = if self.fetch_next.remove(&id) {
            false
        } else {
            self.fetch_next.insert(id.clone());
            true
        };
        Some((id, sync))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Screen {
    #[default]
    Tasks,
    Settings,
    Connection,
}

struct Prototype {
    badges: collections::Badges,
    preferences: collections::Preferences,
    bulk: Option<(String, Entity<TextareaState>)>,
    editor: properties::Editor,
    sorting: sorting::Sorting,
    picker: Option<calendar::Picker>,
    returning_to_date: Option<Field>,
    filter: TaskFilter,
    local_counts: HashMap<TaskFilter, u64>,
    statuses: Vec<StatusDefinition>,
    status_editor: status_settings::StatusEditor,
    startup: startup::Startup,
    updates: updates::Updates,
    runtime: runtime::Preferences,
    screen: Screen,
    sidebar_hidden: bool,
    store: Option<Store>,
    accounts: Vec<Account>,
    lists: Vec<TaskList>,
    selected_list: Option<String>,
    selected_task: Option<Task>,
    tasks: Vec<Task>,
    page: u64,
    has_next: bool,
    pending: i64,
    error: Option<String>,
    subtask_input: Option<(String, Entity<InputState>)>,
    task_input: Option<Entity<InputState>>,
    recurrence_date_input: Option<Entity<InputState>>,
    recurrence_count_input: Option<Entity<InputState>>,
    recurrence_form_list: Option<String>,
    frequency: &'static str,
    search_input: Option<Entity<InputState>>,
    collection: Option<Collection>,
    search_results: Option<Vec<SearchHit>>,
    search_truncated: bool,
    search_loading: bool,
    search_generation: u64,
    list_input: Option<(String, Entity<InputState>)>,
    sharing: Option<SharingState>,
    server_input: Option<Entity<InputState>>,
    manual_inputs: Option<(Entity<InputState>, Entity<InputState>)>,
    remote_input: Option<Entity<InputState>>,
    due_input: Option<Entity<InputState>>,
    description_input: Option<Entity<TextareaState>>,
    reminder_input: Option<Entity<InputState>>,
    database_path: Option<PathBuf>,
    data_lock: Option<Arc<File>>,
    login_status: Option<String>,
    adding_account: bool,
    login_in_progress: bool,
    discovery_in_progress: bool,
    removal_confirmation: Option<String>,
    reminder_clear_confirmation: Option<ReminderClearConfirmation>,
    removing_account: Option<String>,
    remote_views: HashMap<String, RemoteView>,
    view_generation: HashMap<String, u64>,
    remote_loading: HashSet<String>,
    sync_loading: HashSet<String>,
    list_attempts: HashMap<String, std::time::Instant>,
    list_review: Option<ListReview>,
    sync_status: HashMap<String, String>,
    selected_remote: Option<RemoteTask>,
    editing_remote: bool,
    editing_due: bool,
    editing_description: bool,
    editing_reminder: bool,
    reminder_edit_expected: Option<Option<i64>>,
    reminders_loading: bool,
    notification_status: Option<String>,
    confirm_remote_delete: bool,
    scheduler: Scheduler,
}

struct SharingState {
    list: TaskList,
    input: Entity<InputState>,
    shares: Option<Vec<tasks_caldav::CalendarShare>>,
    busy: bool,
    message: Option<String>,
}

#[derive(Clone)]
struct ListReview {
    list: TaskList,
    operation: String,
    observed: Option<tasks_caldav::TaskList>,
}

type ReminderClearConfirmation = (String, Vec<(String, i64, i64)>);

#[derive(Clone)]
enum SearchIdentity {
    Local(String),
    Remote {
        url: String,
        uid: String,
        recurrence: Option<tasks_ical::RawValue>,
    },
}

#[derive(Clone)]
struct SearchHit {
    list_id: String,
    label: String,
    page: u64,
    identity: SearchIdentity,
}

#[derive(Default)]
struct RemoteView {
    properties: HashMap<String, tasks_core::PropertyDraft>,
    server_times: HashMap<(String, String), Option<i64>>,
    filtered: HashMap<TaskFilter, Vec<usize>>,
    custom_statuses: HashMap<String, TaskFilter>,
    tasks: Vec<RemoteTask>,
    creation_conflicts: HashMap<String, SyncConflict>,
    unreadable: usize,
    error: Option<String>,
}

#[derive(Clone)]
struct RemoteTask {
    todo: Todo,
    url: String,
    etag: String,
    draft_revision: Option<i64>,
    description_revision: Option<i64>,
    description_conflict: Option<SyncConflict>,
    completion_revision: Option<i64>,
    completion_allowed: bool,
    completion_conflict: Option<SyncConflict>,
    priority_revision: Option<i64>,
    priority_conflict: Option<SyncConflict>,
    due_date_revision: Option<i64>,
    due_date_conflict: Option<SyncConflict>,
    deletion_id: Option<String>,
    deletion_state: Option<String>,
    deletion_conflict: Option<SyncConflict>,
    deletion_observation: Option<DeletionObservation>,
    unavailable: bool,
    conflict: Option<SyncConflict>,
}

fn validate_recurrence_form(title: &str, date: &str, count: &str) -> Result<u32, &'static str> {
    if title.trim().is_empty() {
        return Err("Enter a task title.");
    }
    let parsed = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| "Enter a valid date in YYYY-MM-DD format.")?;
    if parsed.format("%Y-%m-%d").to_string() != date {
        return Err("Enter a valid date in YYYY-MM-DD format.");
    }
    let number = count
        .parse::<u32>()
        .map_err(|_| "Enter a positive number of occurrences.")?;
    if number == 0 {
        return Err("Enter a positive number of occurrences.");
    }
    Ok(number)
}

fn remote_task_details(todo: &Todo) -> String {
    let mut lines = vec![
        todo.summary
            .as_deref()
            .unwrap_or("Untitled task")
            .to_owned(),
    ];
    if let Some(description) = &todo.description {
        lines.push(format!("Description: {description}"));
    }
    for (label, value) in [
        ("Start", &todo.start),
        ("Due", &todo.due),
        ("Completed", &todo.completed_at),
        ("Progress", &todo.percent_complete),
        ("Priority", &todo.priority),
        ("URL", &todo.url),
    ] {
        if let Some(value) = value {
            let parameters = value
                .parameters
                .iter()
                .map(|(key, values)| format!("{key}={}", values.join(",")))
                .collect::<Vec<_>>()
                .join("; ");
            let suffix = if parameters.is_empty() {
                String::new()
            } else {
                format!(" ({parameters})")
            };
            lines.push(format!("{label}: {}{suffix}", value.value));
        }
    }
    if let Some(location) = &todo.location {
        lines.push(format!("Location: {location}"));
    }
    if !todo.categories.is_empty() {
        lines.push(format!("Categories: {}", todo.categories.join(", ")));
    }
    if let Some(rule) = &todo.recurrence_rule {
        lines.push(format!("Recurrence: {rule}"));
    }
    if todo.has_recurrence_dates {
        lines.push("Additional recurrence dates or exceptions".into());
    }
    if todo.alarms > 0 {
        lines.push(format!("Reminders: {}", todo.alarms));
    }
    lines.join("\n")
}

fn cached_recurrence_details(
    store: &Store,
    list_id: &str,
    task: &RemoteTask,
    today: chrono::NaiveDate,
) -> Option<String> {
    if task.todo.recurrence_id.is_some() {
        return None;
    }
    let resource = store
        .observed_remote_resources(list_id)
        .ok()?
        .into_iter()
        .find(|resource| resource.url == task.url && resource.etag == task.etag)?;
    match tasks_ical::next_simple_occurrence(&resource.icalendar, today).ok()? {
        Some(date) => Some(format!("Next occurrence: {date}")),
        None => Some("No future occurrences".into()),
    }
}

fn editable_due_date(todo: &Todo) -> Option<String> {
    let Some(raw) = &todo.due else {
        return Some(String::new());
    };
    if raw.parameters.len() != 1
        || !raw.parameters[0].0.eq_ignore_ascii_case("VALUE")
        || raw.parameters[0].1.len() != 1
        || !raw.parameters[0].1[0].eq_ignore_ascii_case("DATE")
    {
        return None;
    }
    let date = chrono::NaiveDate::parse_from_str(&raw.value, "%Y%m%d").ok()?;
    if date.format("%Y%m%d").to_string() != raw.value {
        return None;
    }
    Some(date.format("%Y-%m-%d").to_string())
}

enum RemoteEvent {
    Cached(RemoteView),
    Finished(Result<RemoteView, String>),
}

fn remote_view(store: &Store, list_id: &str) -> Result<RemoteView, String> {
    let mut view = RemoteView {
        creation_conflicts: store
            .creation_conflicts_for_list(list_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|conflict| (conflict.entity_id.clone(), conflict))
            .collect(),
        ..RemoteView::default()
    };
    let conflicts: HashMap<_, _> = store
        .summary_conflicts_for_list(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|conflict| (conflict.operation_id.clone(), conflict))
        .collect();
    let description_conflicts: HashMap<_, _> = store
        .description_conflicts_for_list(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|conflict| (conflict.operation_id.clone(), conflict))
        .collect();
    let completion_conflicts: HashMap<_, _> = store
        .completion_conflicts_for_list(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|conflict| (conflict.operation_id.clone(), conflict))
        .collect();
    let priority_conflicts: HashMap<_, _> = store
        .priority_conflicts_for_list(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|conflict| (conflict.operation_id.clone(), conflict))
        .collect();
    let due_date_conflicts: HashMap<_, _> = store
        .due_date_conflicts_for_list(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|conflict| (conflict.operation_id.clone(), conflict))
        .collect();
    let deletion_conflicts: HashMap<_, _> = store
        .deletion_conflicts_for_list(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|conflict| (conflict.operation_id.clone(), conflict))
        .collect();
    let mut drafts: HashMap<_, _> = store
        .remote_summary_drafts(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|draft| (draft.remote_url.clone(), draft))
        .collect();
    let mut descriptions: HashMap<_, _> = store
        .remote_description_drafts(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|draft| (draft.remote_url.clone(), draft))
        .collect();
    let mut completions: HashMap<_, _> = store
        .remote_completion_drafts(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|draft| (draft.remote_url.clone(), draft))
        .collect();
    let mut priorities: HashMap<_, _> = store
        .remote_priority_drafts(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|draft| (draft.remote_url.clone(), draft))
        .collect();
    let mut due_dates: HashMap<_, _> = store
        .remote_due_date_drafts(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|draft| (draft.remote_url.clone(), draft))
        .collect();
    let mut deletions: HashMap<_, _> = store
        .remote_deletion_drafts(list_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|draft| (draft.remote_url.clone(), draft))
        .collect();
    let mut resources = tasks_sync::captured_tasks(store, list_id).map_err(|e| e.to_string())?;
    for draft in store.property_drafts(list_id).map_err(|e| e.to_string())? {
        let moving = draft.destination.is_some() && !draft.blocked;
        let parsed = tasks_ical::parse_resource(&draft.body);
        let task = parsed
            .as_ref()
            .ok()
            .and_then(|v| v.first())
            .ok_or("Unreadable local property edit")?;
        if draft.list_id == list_id {
            if moving {
                resources.retain(|r| r.url != draft.base.url);
                continue;
            }
        } else if !moving
            || resources.iter().any(|r| {
                r.tasks
                    .as_ref()
                    .is_ok_and(|items| items.iter().any(|t| t.uid == task.uid))
            })
        {
            continue;
        }
        let replacement = tasks_sync::CapturedResource {
            url: draft.base.url.clone(),
            etag: draft.base.etag.clone(),
            server_reminder: tasks_ical::server_reminder(&draft.body)
                .map(|t| t.map(|v| v.timestamp())),
            tasks: parsed,
        };
        if let Some(item) = resources.iter_mut().find(|r| r.url == draft.base.url) {
            *item = replacement;
        } else {
            resources.push(replacement);
        }
        view.properties.insert(draft.base.url.clone(), draft);
    }
    for resource in resources {
        match resource.tasks {
            Ok(tasks) => {
                if tasks.len() == 1
                    && let Ok(time) = resource.server_reminder
                {
                    view.server_times
                        .insert((resource.url.clone(), resource.etag.clone()), time);
                }
                let completion_allowed = tasks.len() == 1
                    && tasks[0].recurrence_id.is_none()
                    && tasks[0].recurrence_rule.is_none()
                    && !tasks[0].has_recurrence_dates;
                let base_uid = drafts
                    .get(&resource.url)
                    .and_then(|draft| tasks_ical::parse_resource(&draft.base.icalendar).ok())
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| task.uid);
                let description_uid = descriptions
                    .get(&resource.url)
                    .and_then(|draft| tasks_ical::parse_resource(&draft.base.icalendar).ok())
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| task.uid);
                let completion_uid = completions
                    .get(&resource.url)
                    .and_then(|draft| tasks_ical::parse_resource(&draft.base.icalendar).ok())
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| task.uid);
                let deletion_uid = deletions
                    .get(&resource.url)
                    .and_then(|draft| tasks_ical::parse_resource(&draft.base.icalendar).ok())
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| task.uid);
                let priority_uid = priorities
                    .get(&resource.url)
                    .and_then(|draft| tasks_ical::parse_resource(&draft.base.icalendar).ok())
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| task.uid);
                let due_date_uid = due_dates
                    .get(&resource.url)
                    .and_then(|draft| tasks_ical::parse_resource(&draft.base.icalendar).ok())
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| task.uid);
                let mut applied = false;
                let mut description_applied = false;
                let mut completion_applied = false;
                let mut deletion_applied = false;
                let mut priority_applied = false;
                let mut due_date_applied = false;
                for mut task in tasks {
                    let draft = drafts.get(&resource.url).filter(|_| {
                        task.recurrence_id.is_none()
                            && base_uid.as_deref() == Some(task.uid.as_str())
                    });
                    let revision = draft.map(|draft| {
                        task.summary = Some(draft.summary.clone());
                        applied = true;
                        draft.revision
                    });
                    let conflict = draft.and_then(|draft| conflicts.get(&draft.id).cloned());
                    let description = descriptions.get(&resource.url).filter(|_| {
                        task.recurrence_id.is_none()
                            && description_uid.as_deref() == Some(task.uid.as_str())
                    });
                    let description_revision = description.map(|draft| {
                        task.description =
                            (!draft.description.is_empty()).then(|| draft.description.clone());
                        description_applied = true;
                        draft.revision
                    });
                    let description_conflict =
                        description.and_then(|draft| description_conflicts.get(&draft.id).cloned());
                    let completion = completions.get(&resource.url).filter(|_| {
                        task.recurrence_id.is_none()
                            && completion_uid.as_deref() == Some(task.uid.as_str())
                    });
                    let completion_revision = completion.map(|draft| {
                        task.status = Some(
                            if draft.completed_at.is_some() {
                                "COMPLETED"
                            } else {
                                "NEEDS-ACTION"
                            }
                            .into(),
                        );
                        completion_applied = true;
                        draft.revision
                    });
                    let completion_conflict =
                        completion.and_then(|draft| completion_conflicts.get(&draft.id).cloned());
                    let priority = priorities.get(&resource.url).filter(|_| {
                        task.recurrence_id.is_none()
                            && priority_uid.as_deref() == Some(task.uid.as_str())
                    });
                    let priority_revision = priority.map(|draft| {
                        task.priority = Some(tasks_ical::RawValue {
                            value: draft.priority.to_string(),
                            parameters: Vec::new(),
                        });
                        priority_applied = true;
                        draft.revision
                    });
                    let priority_conflict =
                        priority.and_then(|draft| priority_conflicts.get(&draft.id).cloned());
                    let due_date = due_dates.get(&resource.url).filter(|_| {
                        task.recurrence_id.is_none()
                            && due_date_uid.as_deref() == Some(task.uid.as_str())
                    });
                    let due_date_revision = due_date.map(|draft| {
                        task.due = draft.due_date.as_ref().map(|value| tasks_ical::RawValue {
                            value: value.replace('-', ""),
                            parameters: vec![("VALUE".into(), vec!["DATE".into()])],
                        });
                        due_date_applied = true;
                        draft.revision
                    });
                    let due_date_conflict =
                        due_date.and_then(|draft| due_date_conflicts.get(&draft.id).cloned());
                    let deletion = deletions
                        .get(&resource.url)
                        .filter(|_| {
                            task.recurrence_id.is_none()
                                && deletion_uid.as_deref() == Some(task.uid.as_str())
                        })
                        .inspect(|_| {
                            deletion_applied = true;
                        });
                    view.tasks.push(RemoteTask {
                        todo: task,
                        url: resource.url.clone(),
                        etag: resource.etag.clone(),
                        draft_revision: revision,
                        description_revision,
                        description_conflict,
                        completion_revision,
                        completion_allowed,
                        completion_conflict,
                        priority_revision,
                        priority_conflict,
                        due_date_revision,
                        due_date_conflict,
                        deletion_id: deletion.map(|draft| draft.id.clone()),
                        deletion_state: deletion.map(|draft| draft.state.clone()),
                        deletion_conflict: deletion
                            .and_then(|draft| deletion_conflicts.get(&draft.id).cloned()),
                        deletion_observation: deletion.and_then(|draft| draft.observation.clone()),
                        unavailable: view
                            .properties
                            .get(&resource.url)
                            .is_some_and(|d| d.blocked || d.destination.is_some()),
                        conflict,
                    });
                }
                if applied {
                    drafts.remove(&resource.url);
                }
                if description_applied {
                    descriptions.remove(&resource.url);
                }
                if completion_applied {
                    completions.remove(&resource.url);
                }
                if priority_applied {
                    priorities.remove(&resource.url);
                }
                if due_date_applied {
                    due_dates.remove(&resource.url);
                }
                if deletion_applied {
                    deletions.remove(&resource.url);
                }
            }
            Err(_) => view.unreadable += 1,
        }
    }
    let mut remaining: Vec<_> = drafts.into_values().collect();
    remaining.sort_by(|a, b| a.remote_url.cmp(&b.remote_url));
    for draft in remaining {
        match tasks_ical::parse_resource(&draft.base.icalendar)
            .ok()
            .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
        {
            Some(mut task) => {
                task.summary = Some(draft.summary);
                view.tasks.push(RemoteTask {
                    todo: task,
                    url: draft.remote_url,
                    etag: draft.base.etag,
                    draft_revision: Some(draft.revision),
                    description_revision: None,
                    description_conflict: None,
                    completion_revision: None,
                    completion_allowed: false,
                    completion_conflict: None,
                    priority_revision: None,
                    priority_conflict: None,
                    due_date_revision: None,
                    due_date_conflict: None,
                    deletion_id: None,
                    deletion_state: None,
                    deletion_conflict: None,
                    deletion_observation: None,
                    unavailable: true,
                    conflict: conflicts.get(&draft.id).cloned(),
                });
            }
            None => view.unreadable += 1,
        }
    }
    for draft in descriptions.into_values() {
        match tasks_ical::parse_resource(&draft.base.icalendar)
            .ok()
            .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
        {
            Some(mut task) => {
                let value = (!draft.description.is_empty()).then(|| draft.description.clone());
                if let Some(existing) = view.tasks.iter_mut().find(|item| {
                    item.unavailable && item.url == draft.remote_url && item.todo.uid == task.uid
                }) {
                    existing.todo.description = value;
                    existing.description_revision = Some(draft.revision);
                    existing.description_conflict = description_conflicts.get(&draft.id).cloned();
                } else {
                    task.description = value;
                    view.tasks.push(RemoteTask {
                        todo: task,
                        url: draft.remote_url,
                        etag: draft.base.etag,
                        draft_revision: None,
                        description_revision: Some(draft.revision),
                        description_conflict: description_conflicts.get(&draft.id).cloned(),
                        completion_revision: None,
                        completion_allowed: false,
                        completion_conflict: None,
                        priority_revision: None,
                        priority_conflict: None,
                        due_date_revision: None,
                        due_date_conflict: None,
                        deletion_id: None,
                        deletion_state: None,
                        deletion_conflict: None,
                        deletion_observation: None,
                        unavailable: true,
                        conflict: None,
                    });
                }
            }
            None => view.unreadable += 1,
        }
    }
    let mut remaining_completions: Vec<_> = completions.into_values().collect();
    remaining_completions.sort_by(|a, b| a.remote_url.cmp(&b.remote_url));
    for draft in remaining_completions {
        match tasks_ical::parse_resource(&draft.base.icalendar)
            .ok()
            .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
        {
            Some(mut task) => {
                let status = if draft.completed_at.is_some() {
                    "COMPLETED"
                } else {
                    "NEEDS-ACTION"
                };
                if let Some(existing) = view.tasks.iter_mut().find(|item| {
                    item.unavailable && item.url == draft.remote_url && item.todo.uid == task.uid
                }) {
                    existing.todo.status = Some(status.into());
                    existing.completion_revision = Some(draft.revision);
                    existing.completion_conflict = completion_conflicts.get(&draft.id).cloned();
                } else {
                    task.status = Some(status.into());
                    view.tasks.push(RemoteTask {
                        todo: task,
                        url: draft.remote_url,
                        etag: draft.base.etag,
                        draft_revision: None,
                        description_revision: None,
                        description_conflict: None,
                        completion_revision: Some(draft.revision),
                        completion_allowed: false,
                        completion_conflict: completion_conflicts.get(&draft.id).cloned(),
                        priority_revision: None,
                        priority_conflict: None,
                        due_date_revision: None,
                        due_date_conflict: None,
                        deletion_id: None,
                        deletion_state: None,
                        deletion_conflict: None,
                        deletion_observation: None,
                        unavailable: true,
                        conflict: None,
                    });
                }
            }
            None => view.unreadable += 1,
        }
    }
    for draft in priorities.into_values() {
        match tasks_ical::parse_resource(&draft.base.icalendar)
            .ok()
            .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
        {
            Some(mut task) => {
                let value = Some(tasks_ical::RawValue {
                    value: draft.priority.to_string(),
                    parameters: Vec::new(),
                });
                if let Some(existing) = view.tasks.iter_mut().find(|item| {
                    item.unavailable && item.url == draft.remote_url && item.todo.uid == task.uid
                }) {
                    existing.todo.priority = value;
                    existing.priority_revision = Some(draft.revision);
                    existing.priority_conflict = priority_conflicts.get(&draft.id).cloned();
                } else {
                    task.priority = value;
                    view.tasks.push(RemoteTask {
                        todo: task,
                        url: draft.remote_url,
                        etag: draft.base.etag,
                        draft_revision: None,
                        description_revision: None,
                        description_conflict: None,
                        completion_revision: None,
                        completion_allowed: false,
                        completion_conflict: None,
                        priority_revision: Some(draft.revision),
                        priority_conflict: priority_conflicts.get(&draft.id).cloned(),
                        due_date_revision: None,
                        due_date_conflict: None,
                        deletion_id: None,
                        deletion_state: None,
                        deletion_conflict: None,
                        deletion_observation: None,
                        unavailable: true,
                        conflict: None,
                    });
                }
            }
            None => view.unreadable += 1,
        }
    }
    for draft in due_dates.into_values() {
        match tasks_ical::parse_resource(&draft.base.icalendar)
            .ok()
            .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
        {
            Some(mut task) => {
                let value = draft.due_date.as_ref().map(|value| tasks_ical::RawValue {
                    value: value.replace('-', ""),
                    parameters: vec![("VALUE".into(), vec!["DATE".into()])],
                });
                if let Some(existing) = view.tasks.iter_mut().find(|item| {
                    item.unavailable && item.url == draft.remote_url && item.todo.uid == task.uid
                }) {
                    existing.todo.due = value;
                    existing.due_date_revision = Some(draft.revision);
                    existing.due_date_conflict = due_date_conflicts.get(&draft.id).cloned();
                } else {
                    task.due = value;
                    view.tasks.push(RemoteTask {
                        todo: task,
                        url: draft.remote_url,
                        etag: draft.base.etag,
                        draft_revision: None,
                        description_revision: None,
                        description_conflict: None,
                        completion_revision: None,
                        completion_allowed: false,
                        completion_conflict: None,
                        priority_revision: None,
                        priority_conflict: None,
                        due_date_revision: Some(draft.revision),
                        due_date_conflict: due_date_conflicts.get(&draft.id).cloned(),
                        deletion_id: None,
                        deletion_state: None,
                        deletion_conflict: None,
                        deletion_observation: None,
                        unavailable: true,
                        conflict: None,
                    });
                }
            }
            None => view.unreadable += 1,
        }
    }
    let mut remaining_deletions: Vec<_> = deletions.into_values().collect();
    remaining_deletions.sort_by(|a, b| a.remote_url.cmp(&b.remote_url));
    for draft in remaining_deletions {
        match tasks_ical::parse_resource(&draft.base.icalendar)
            .ok()
            .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
        {
            Some(task) => view.tasks.push(RemoteTask {
                todo: task,
                url: draft.remote_url,
                etag: draft.base.etag,
                draft_revision: None,
                description_revision: None,
                description_conflict: None,
                completion_revision: None,
                completion_allowed: false,
                completion_conflict: None,
                priority_revision: None,
                priority_conflict: None,
                due_date_revision: None,
                due_date_conflict: None,
                deletion_id: Some(draft.id.clone()),
                deletion_state: Some(draft.state),
                deletion_conflict: deletion_conflicts.get(&draft.id).cloned(),
                deletion_observation: draft.observation,
                unavailable: true,
                conflict: None,
            }),
            None => view.unreadable += 1,
        }
    }
    view.custom_statuses = store.custom_statuses(list_id).map_err(|e| e.to_string())?;
    view.index_filters();
    Ok(view)
}

enum LoginEvent {
    Browser(String),
    Finished(Result<(String, bool), String>),
}

enum LoginRequest {
    Add(String),
    Reauthenticate(Account),
    Manual(String, String, Zeroizing<String>),
}

type LoadedData = (
    Store,
    Vec<Account>,
    Vec<TaskList>,
    i64,
    PathBuf,
    Arc<File>,
    usize,
);

fn parse_local_reminder_time(value: &str) -> Result<Option<i64>, &'static str> {
    use chrono::TimeZone;
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    for format in ["%Y-%m-%d %H:%M:%S %:z", "%Y-%m-%d %H:%M %:z"] {
        if let Ok(date) = chrono::DateTime::parse_from_str(value, format)
            && date.format(format).to_string() == value
        {
            return Ok(Some(date.timestamp()));
        }
    }
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(date) = chrono::NaiveDateTime::parse_from_str(value, format)
            && date.format(format).to_string() == value
        {
            return resolve_reminder_local_time(chrono::Local.from_local_datetime(&date)).map(Some);
        }
    }
    Err(
        "Use YYYY-MM-DD HH:MM, optionally with seconds and an offset such as +01:00, or leave empty to clear.",
    )
}

fn resolve_reminder_local_time<T: chrono::TimeZone>(
    value: chrono::MappedLocalTime<chrono::DateTime<T>>,
) -> Result<i64, &'static str> {
    match value {
        chrono::MappedLocalTime::Single(date) => Ok(date.timestamp()),
        chrono::MappedLocalTime::Ambiguous(_, _) => Err(
            "This local time occurs twice. Add an offset such as +01:00 to choose the intended time.",
        ),
        chrono::MappedLocalTime::None => Err(
            "This local time does not exist in your time zone. Choose another time or add an explicit offset.",
        ),
    }
}

fn format_reminder_time(timestamp: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(timestamp, 0).map(|date| {
        let local = date.with_timezone(&chrono::Local);
        let format = if timestamp.rem_euclid(60) == 0 {
            "%Y-%m-%d %H:%M %:z"
        } else {
            "%Y-%m-%d %H:%M:%S %:z"
        };
        local.format(format).to_string()
    })
}

type DueReminder = (LocalReminder, Option<String>, bool, String);

fn notification_text(privacy_mode: bool, list_title: &str, task_title: &str) -> (String, String) {
    if privacy_mode {
        ("Task reminder".into(), "A task reminder is due.".into())
    } else {
        (format!("Task reminder · {list_title}"), task_title.into())
    }
}

fn inspect_due_reminders(store: &Store, now: i64) -> Result<Vec<DueReminder>, String> {
    let mut result = Vec::new();
    let mut offset = 0;
    loop {
        let page = store
            .due_local_reminders_page(now, offset)
            .map_err(|e| e.to_string())?;
        let count = page.len();
        for reminder in page {
            if let Some(url) = &reminder.remote_url {
                let Some(resource) = store
                    .observed_remote_resources(&reminder.list_id)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|resource| &resource.url == url)
                else {
                    continue;
                };
                let Ok(tasks) = tasks_ical::parse_resource(&resource.icalendar) else {
                    continue;
                };
                if tasks.len() != 1
                    || tasks[0].uid != reminder.uid
                    || tasks[0].recurrence_id.is_some()
                    || tasks[0].recurrence_rule.is_some()
                    || tasks[0].has_recurrence_dates
                {
                    continue;
                }
                let completed = tasks[0]
                    .status
                    .as_deref()
                    .is_some_and(|status| status.eq_ignore_ascii_case("COMPLETED"))
                    || tasks[0]
                        .percent_complete
                        .as_ref()
                        .is_some_and(|value| value.value == "100");
                let cancelled = tasks[0]
                    .status
                    .as_deref()
                    .is_some_and(|status| status.eq_ignore_ascii_case("CANCELLED"));
                if !cancelled {
                    let title = store
                        .remote_summary_drafts(&reminder.list_id)
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .find(|draft| draft.remote_url == *url)
                        .filter(|draft| {
                            tasks_ical::parse_resource(&draft.base.icalendar)
                                .ok()
                                .is_some_and(|base| base.len() == 1 && base[0].uid == reminder.uid)
                        })
                        .map(|draft| draft.summary)
                        .or_else(|| tasks[0].summary.clone())
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or_else(|| reminder.title.clone());
                    result.push((reminder, Some(resource.etag), completed, title));
                }
            } else {
                let title = reminder.title.clone();
                result.push((reminder, None, false, title));
            }
            if result.len() >= 100 {
                return Ok(result);
            }
        }
        if count < 100 {
            break;
        }
        offset += count as u64;
    }
    Ok(result)
}

fn task_relatives(
    store: &Store,
    list_id: &str,
    local: Option<&Task>,
    remote: Option<&RemoteTask>,
    view: Option<&RemoteView>,
) -> Result<Vec<SearchHit>, tasks_core::Error> {
    let remote = remote.filter(|task| !task.unavailable && task.todo.recurrence_id.is_none());
    if local.is_none() && remote.is_none() {
        return Ok(Vec::new());
    }
    let local_id = local.map(|task| task.id.as_str());
    let uid = remote.map(|task| task.todo.uid.as_str());
    let mut links = Vec::new();
    for related in store.related_local_tasks(list_id, local_id, uid)? {
        let role = if related.is_parent {
            "Parent"
        } else {
            "Subtask"
        };
        links.push(SearchHit {
            list_id: list_id.to_owned(),
            label: format!("{role} · {}", related.title),
            identity: SearchIdentity::Local(related.id),
            page: related.offset / PAGE_SIZE,
        });
    }
    if let Some(view) = view {
        let parent_uid = match local_id {
            Some(id) => store.parent_uid(list_id, id)?,
            None => None,
        };
        for (index, item) in view.tasks.iter().enumerate() {
            if item.unavailable
                || item.todo.recurrence_id.is_some()
                || uid == Some(item.todo.uid.as_str())
            {
                continue;
            }
            let role = if remote.is_some_and(|t| t.todo.parent_uids.contains(&item.todo.uid))
                || parent_uid.as_ref() == Some(&item.todo.uid)
            {
                "Parent"
            } else if remote.is_some_and(|t| item.todo.parent_uids.contains(&t.todo.uid)) {
                "Subtask"
            } else {
                continue;
            };
            links.push(SearchHit {
                list_id: list_id.to_owned(),
                label: format!(
                    "{role} · {}",
                    item.todo.summary.as_deref().unwrap_or("Untitled task")
                ),
                identity: SearchIdentity::Remote {
                    url: item.url.clone(),
                    uid: item.todo.uid.clone(),
                    recurrence: None,
                },
                page: index as u64 / PAGE_SIZE,
            });
        }
    }
    Ok(links)
}

fn tag_matches<'a>(query: &str, tags: impl Iterator<Item = &'a str> + Clone) -> Option<bool> {
    let required = query.strip_prefix('#')?;
    Some(required.split(',').all(|tag| {
        let wanted = tag.trim().trim_start_matches('#');
        !wanted.is_empty() && tags.clone().any(|v| v.trim().to_lowercase() == wanted)
    }))
}

#[test]
fn tag_search_requires_whole_tags() {
    let tags = ["Work", "Health care"];
    assert_eq!(
        tag_matches("#work, #health care", tags.into_iter()),
        Some(true)
    );
    assert_eq!(tag_matches("#wor", tags.into_iter()), Some(false));
    assert_eq!(tag_matches("work", tags.into_iter()), None);
}

fn search_cached_tasks(
    store: &Store,
    query: &str,
    collection: Option<Collection>,
) -> Result<(Vec<SearchHit>, bool), String> {
    let today = chrono::Local::now().date_naive();
    let query = query.trim().to_lowercase();
    if query.is_empty() && collection.is_none() {
        return Ok((Vec::new(), false));
    }
    let mut hits = Vec::new();
    for account in store.accounts().map_err(|e| e.to_string())? {
        for list in store.lists(&account.id).map_err(|e| e.to_string())? {
            let mut offset = 0;
            loop {
                let page = if list.local_only {
                    store.tasks_page(&list.id, 100, offset)
                } else {
                    store.unuploaded_tasks_page(&list.id, 100, offset)
                }
                .map_err(|e| e.to_string())?;
                let count = page.len();
                for (index, task) in page.into_iter().enumerate() {
                    let details = store.task_details(&task.id).map_err(|e| e.to_string())?;
                    let facts = collections::Facts {
                        closed: task.completed || details.status == "CANCELLED",
                        priority: task.priority,
                        start: details.start_date.as_deref(),
                        due: task.due_date.as_deref(),
                    };
                    if collection.map_or_else(
                        || {
                            if let Some(matches) = tag_matches(&query, details.tags.split(',')) {
                                return matches;
                            }
                            [
                                &task.title,
                                &task.description,
                                &details.location,
                                &details.tags,
                                &details.url,
                            ]
                            .iter()
                            .any(|v| v.to_lowercase().contains(&query))
                        },
                        |c| facts.matches(c, today),
                    ) {
                        hits.push(SearchHit {
                            list_id: list.id.clone(),
                            label: format!(
                                "{} · {} · {}",
                                account.username, list.title, task.title
                            ),
                            page: (offset + index as u64) / PAGE_SIZE,
                            identity: SearchIdentity::Local(task.id),
                        });
                        if collection.is_none() && hits.len() > 100 {
                            hits.truncate(100);
                            return Ok((hits, true));
                        }
                    }
                }
                if count < 100 {
                    break;
                }
                offset += 100;
            }
            if !list.local_only {
                for (index, task) in remote_view(store, &list.id)?.tasks.into_iter().enumerate() {
                    let todo = &task.todo;
                    let matches = [
                        todo.summary.as_deref(),
                        todo.description.as_deref(),
                        todo.location.as_deref(),
                        todo.url.as_ref().map(|u| u.value.as_str()),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| value.to_lowercase().contains(&query))
                        || todo
                            .categories
                            .iter()
                            .any(|value| value.to_lowercase().contains(&query));
                    let matches = tag_matches(&query, todo.categories.iter().map(String::as_str))
                        .unwrap_or(matches);
                    if collection.map_or(matches, |c| {
                        collections::Facts::remote(&task)
                            .is_some_and(|facts| facts.matches(c, today))
                    }) {
                        hits.push(SearchHit {
                            list_id: list.id.clone(),
                            label: format!(
                                "{} · {} · {}",
                                account.username,
                                list.title,
                                todo.summary.as_deref().unwrap_or("Untitled task")
                            ),
                            page: index as u64 / PAGE_SIZE,
                            identity: SearchIdentity::Remote {
                                url: task.url,
                                uid: todo.uid.clone(),
                                recurrence: todo.recurrence_id.clone(),
                            },
                        });
                        if collection.is_none() && hits.len() > 100 {
                            hits.truncate(100);
                            return Ok((hits, true));
                        }
                    }
                }
            }
        }
    }
    Ok((hits, false))
}

fn notification_tag(tag: &str) -> Option<(&str, i64)> {
    let (id, revision) = tag.strip_prefix("task-")?.rsplit_once('-')?;
    Some((id, revision.parse().ok()?))
}

fn notification_search_hit(
    store: &Store,
    lists: &[TaskList],
    tag: &str,
) -> Result<Option<SearchHit>, String> {
    let Some((id, revision)) = notification_tag(tag) else {
        return Ok(None);
    };
    let Some(target) = store
        .reminder_target(id, revision)
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let Some(list) = lists.iter().find(|list| list.id == target.list_id) else {
        return Ok(None);
    };
    if let Some(url) = target.remote_url {
        let view = remote_view(store, &list.id)?;
        let Some((index, task)) = view.tasks.iter().enumerate().find(|(_, task)| {
            task.url == url
                && task.todo.uid == target.uid
                && task.todo.recurrence_id.is_none()
                && task.todo.recurrence_rule.is_none()
                && !task.todo.has_recurrence_dates
                && !task.unavailable
                && task.deletion_id.is_none()
        }) else {
            return Ok(None);
        };
        let inactive = task.todo.status.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case("COMPLETED") || s.eq_ignore_ascii_case("CANCELLED")
        }) || task
            .todo
            .percent_complete
            .as_ref()
            .is_some_and(|value| value.value == "100");
        if inactive {
            return Ok(None);
        }
        return Ok(Some(SearchHit {
            list_id: list.id.clone(),
            label: String::new(),
            page: index as u64 / PAGE_SIZE,
            identity: SearchIdentity::Remote {
                url,
                uid: target.uid,
                recurrence: None,
            },
        }));
    }
    let Some(task_id) = target.task_id else {
        return Ok(None);
    };
    let mut offset = 0;
    loop {
        let page = if list.local_only {
            store.tasks_page(&list.id, 100, offset)
        } else {
            store.unuploaded_tasks_page(&list.id, 100, offset)
        }
        .map_err(|e| e.to_string())?;
        if let Some(index) = page
            .iter()
            .position(|task| task.id == task_id && !task.completed)
        {
            return Ok(Some(SearchHit {
                list_id: list.id.clone(),
                label: String::new(),
                page: (offset + index as u64) / PAGE_SIZE,
                identity: SearchIdentity::Local(task_id),
            }));
        }
        if page.len() < 100 {
            return Ok(None);
        }
        offset += 100;
    }
}

fn snooze_notification(
    store: &mut Store,
    lists: &[TaskList],
    tag: &str,
    seconds: i64,
    now: i64,
) -> Result<bool, String> {
    if !matches!(seconds, 300 | 900 | 1800 | 3600) {
        return Ok(false);
    }
    let Some((id, revision)) = notification_tag(tag) else {
        return Ok(false);
    };
    let Some(hit) = notification_search_hit(store, lists, tag)? else {
        return Ok(false);
    };
    let etag = if let SearchIdentity::Remote { url, uid, .. } = hit.identity {
        let Some(resource) = store
            .observed_remote_resources(&hit.list_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|resource| resource.url == url)
        else {
            return Ok(false);
        };
        let Ok(tasks) = tasks_ical::parse_resource(&resource.icalendar) else {
            return Ok(false);
        };
        if tasks.len() != 1
            || tasks[0].uid != uid
            || tasks[0].recurrence_id.is_some()
            || tasks[0].recurrence_rule.is_some()
            || tasks[0].has_recurrence_dates
            || tasks[0].status.as_deref().is_some_and(|s| {
                s.eq_ignore_ascii_case("COMPLETED") || s.eq_ignore_ascii_case("CANCELLED")
            })
            || tasks[0]
                .percent_complete
                .as_ref()
                .is_some_and(|p| p.value == "100")
        {
            return Ok(false);
        }
        Some(resource.etag)
    } else {
        None
    };
    let Some(fire_at) = now.checked_add(seconds) else {
        return Ok(false);
    };
    store
        .snooze_reminder(id, revision, fire_at, etag.as_deref())
        .map_err(|e| e.to_string())
}

fn complete_notification(
    store: &mut Store,
    lists: &[TaskList],
    tag: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Option<String>, String> {
    let Some((id, revision)) = notification_tag(tag) else {
        return Ok(None);
    };
    let Some(target) = store
        .reminder_target(id, revision)
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let Some(hit) = notification_search_hit(store, lists, tag)? else {
        return Ok(None);
    };
    let Some(list) = lists.iter().find(|list| list.id == hit.list_id) else {
        return Ok(None);
    };
    let guard = tasks_core::ReminderGuard {
        id: id.into(),
        revision,
        uid: target.uid,
    };
    match hit.identity {
        SearchIdentity::Local(task_id) => {
            if list.local_only {
                store
                    .set_local_task_completion_guarded(&task_id, false, true, Some(&guard))
                    .map_err(|e| e.to_string())?;
            } else {
                let timestamp = now.format("%Y%m%dT%H%M%SZ").to_string();
                store
                    .set_unsent_creation_completion_guarded(
                        &task_id,
                        false,
                        Some(&timestamp),
                        Some(&guard),
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        SearchIdentity::Remote { url, .. } => {
            let Some(resource) = store
                .observed_remote_resources(&list.id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|resource| resource.url == url)
            else {
                return Ok(None);
            };
            tasks_sync::queue_remote_completion_guarded(
                store,
                &list.account_id,
                &list.id,
                &url,
                &resource.etag,
                None,
                Some(now),
                Some(&guard),
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(Some(list.id.clone()))
}

fn lock_data_dir(data_dir: &Path) -> Result<Arc<File>, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join("tasks.lock"))
        .map_err(|error| format!("Could not open application lock: {error}"))?;
    file.try_lock().map_err(|error| {
        format!("Could not lock the data directory; another instance may be running: {error}")
    })?;
    Ok(Arc::new(file))
}

impl Prototype {
    fn refresh_sharing(&mut self, change: Option<(String, Option<bool>)>, cx: &mut Context<Self>) {
        let Some(view) = self.sharing.as_mut() else {
            return;
        };
        if view.busy {
            return;
        }
        let Some(account) = self
            .accounts
            .iter()
            .find(|a| a.id == view.list.account_id)
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let url = match store.remote_list_url(&account.id, &view.list.id) {
            Ok(url) => url,
            Err(error) => {
                view.message = Some(format!("Cannot open sharing: {error}"));
                cx.notify();
                return;
            }
        };
        let list_id = view.list.id.clone();
        view.busy = true;
        view.shares = None;
        view.message = Some("Contacting server…".into());
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result =
                (|| -> Result<(Vec<tasks_caldav::CalendarShare>, Option<String>), String> {
                    let server =
                        ServerUrl::parse(&account.server_url, false).map_err(|e| e.to_string())?;
                    let password = read_password(&account.id).map_err(|e| e.to_string())?;
                    let client = CalDav::new(&server, &account.username, password)
                        .map_err(|e| e.to_string())?;
                    let mut message = change.as_ref().and_then(|(href, access)| {
                        client
                            .update_calendar_share(&url, href, *access)
                            .err()
                            .map(|e| {
                                format!(
                                    "Share change: {e}. Check the server state before retrying."
                                )
                            })
                    });
                    let shares = client.calendar_shares(&url).map_err(|e| match &message {
                        Some(m) => format!("{m} Could not reload shares: {e}"),
                        None => e.to_string(),
                    })?;
                    if let Some((href, expected)) = change {
                        let actual = shares
                            .iter()
                            .find(|share| share.href == href)
                            .map(|share| share.writable);
                        if actual != expected && message.is_none() {
                            message = Some("The server did not confirm the requested permission. Review the current shares before retrying.".into());
                        }
                    }
                    Ok((shares, message))
                })();
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    if let Some(view) = state.sharing.as_mut().filter(|v| v.list.id == list_id) {
                        view.busy = false;
                        match result {
                            Ok((shares, message)) => {
                                view.shares = Some(shares);
                                view.message = message;
                            }
                            Err(error) => {
                                view.shares = None;
                                view.message = Some(format!("Sharing unavailable: {error}"));
                            }
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }
    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.run_search(query, None, cx)
    }
    fn run_search(
        &mut self,
        query: String,
        collection: Option<Collection>,
        cx: &mut Context<Self>,
    ) {
        self.collection = collection;
        self.error = None;
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        if query.trim().is_empty() && collection.is_none() {
            self.search_results = None;
            self.search_loading = false;
            cx.notify();
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        self.search_loading = true;
        self.search_results = None;
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = Store::open(path)
                .map_err(|e| e.to_string())
                .and_then(|store| search_cached_tasks(&store, &query, collection));
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    if state.search_generation != generation {
                        return;
                    }
                    state.search_loading = false;
                    match result {
                        Ok((hits, truncated)) => {
                            state.search_results = Some(hits);
                            state.search_truncated = truncated;
                        }
                        Err(error) => state.error = Some(format!("Search failed: {error}")),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn open_search_hit(&mut self, hit: SearchHit) {
        if !self.can_change_selection() {
            return;
        }
        let Some(list) = self
            .lists
            .iter()
            .find(|list| list.id == hit.list_id)
            .cloned()
        else {
            self.error = Some("The list changed. Search again.".into());
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match hit.identity {
            SearchIdentity::Local(id) => {
                let offset = hit.page.saturating_mul(PAGE_SIZE);
                let page = if list.local_only {
                    store.tasks_page(&list.id, PAGE_SIZE as u32, offset)
                } else {
                    store.unuploaded_tasks_page(&list.id, PAGE_SIZE as u32, offset)
                };
                let Ok(page) = page else {
                    self.error = Some("Could not open the search result.".into());
                    return;
                };
                let Some(task) = page.into_iter().find(|task| task.id == id) else {
                    self.error = Some("The task moved or changed. Search again.".into());
                    return;
                };
                self.filter = TaskFilter::All;
                self.selected_list = Some(list.id);
                self.load_page(hit.page);
                self.selected_task = Some(task);
                self.selected_remote = None;
            }
            SearchIdentity::Remote {
                url,
                uid,
                recurrence,
            } => {
                let Ok(view) = remote_view(store, &list.id) else {
                    self.error = Some("Could not open the cached search result.".into());
                    return;
                };
                let Some((index, task)) = view
                    .tasks
                    .iter()
                    .enumerate()
                    .find(|(_, task)| {
                        task.url == url
                            && task.todo.uid == uid
                            && task.todo.recurrence_id == recurrence
                    })
                    .map(|(index, task)| (index, task.clone()))
                else {
                    self.error = Some("The task changed or disappeared. Search again.".into());
                    return;
                };
                self.filter = TaskFilter::All;
                self.selected_list = Some(list.id.clone());
                self.load_page(index as u64 / PAGE_SIZE);
                self.remote_views.insert(list.id, view);
                self.selected_task = None;
                self.selected_remote = Some(task);
            }
        }
        self.collection = None;
        self.search_results = None;
    }

    fn open_notification(&mut self, tag: &str) {
        if !self.can_change_selection() {
            return;
        }
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match notification_search_hit(store, &self.lists, tag) {
            Ok(Some(hit)) => {
                self.error = None;
                self.screen = Screen::Tasks;
                self.open_search_hit(hit);
            }
            Ok(None) => {
                self.error =
                    Some("This reminder is no longer available or the task has changed.".into())
            }
            Err(error) => self.error = Some(format!("Could not open reminder: {error}")),
        }
    }

    fn snooze_notification(&mut self, tag: &str, seconds: i64) -> bool {
        if !self.can_change_selection() {
            return false;
        }
        let Some(store) = self.store.as_mut() else {
            self.error = Some("Local database is unavailable".into());
            return false;
        };
        match snooze_notification(
            store,
            &self.lists,
            tag,
            seconds,
            chrono::Utc::now().timestamp(),
        ) {
            Ok(true) => {
                self.error = None;
                self.notification_status =
                    Some(format!("Reminder snoozed for {} minutes.", seconds / 60));
                true
            }
            Ok(false) => {
                self.error =
                    Some("This reminder is no longer available or the task has changed.".into());
                false
            }
            Err(error) => {
                self.error = Some(format!("Could not snooze reminder: {error}"));
                false
            }
        }
    }

    fn complete_notification(&mut self, tag: &str, cx: &mut Context<Self>) -> bool {
        if !self.can_change_selection() {
            return false;
        }
        let Some(store) = self.store.as_mut() else {
            self.error = Some("Local database is unavailable".into());
            return false;
        };
        match complete_notification(store, &self.lists, tag, chrono::Utc::now()) {
            Ok(Some(list_id)) => {
                self.error = None;
                self.notification_status = Some("Task marked complete and saved locally.".into());
                let mut refresh_error = None;
                match store.pending_count() {
                    Ok(pending) => self.pending = pending,
                    Err(error) => {
                        refresh_error = Some(format!(
                            "Task completed, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
                if self
                    .lists
                    .iter()
                    .any(|list| list.id == list_id && !list.local_only)
                {
                    let generation = self.view_generation.entry(list_id.clone()).or_default();
                    *generation = generation.wrapping_add(1);
                    match remote_view(store, &list_id) {
                        Ok(view) => {
                            self.remote_views.insert(list_id.clone(), view);
                        }
                        Err(error) => {
                            refresh_error = Some(format!(
                                "Task completed, but the list could not be refreshed: {error}"
                            ))
                        }
                    }
                }
                if self.selected_list.as_deref() == Some(list_id.as_str()) {
                    self.selected_remote = None;
                    self.load_page(self.page);
                }
                if refresh_error.is_some() {
                    self.error = refresh_error;
                }
                self.scheduler_tick(cx);
                true
            }
            Ok(None) => {
                self.error =
                    Some("This reminder is no longer available or the task has changed.".into());
                false
            }
            Err(error) => {
                self.error = Some(format!("Could not complete task: {error}"));
                false
            }
        }
    }

    fn load(data_dir: Option<PathBuf>) -> Self {
        let result = (|| -> Result<LoadedData, String> {
            let data_dir = match data_dir {
                Some(path) => path,
                None => runtime::default_dir()
                    .ok_or_else(|| "Could not locate the user data directory".to_owned())?,
            };
            std::fs::create_dir_all(&data_dir)
                .map_err(|e| format!("Could not create data directory: {e}"))?;
            let data_lock = lock_data_dir(&data_dir)?;
            let database_path = data_dir.join("tasks.sqlite3");
            let mut store = Store::open(&database_path)
                .map_err(|e| format!("Could not open local database: {e}"))?;
            let recovered = store
                .recover_interrupted_uploads()
                .map_err(|e| format!("Could not recover interrupted uploads: {e}"))?;
            let accounts = store
                .accounts()
                .map_err(|e| format!("Could not load accounts: {e}"))?;
            let mut lists = Vec::new();
            for account in &accounts {
                lists.extend(
                    store
                        .lists(&account.id)
                        .map_err(|e| format!("Could not load lists: {e}"))?,
                );
            }
            let pending = store
                .pending_count()
                .map_err(|e| format!("Could not load pending changes: {e}"))?;
            Ok((
                store,
                accounts,
                lists,
                pending,
                database_path,
                data_lock,
                recovered,
            ))
        })();
        let mut state = match result {
            Ok((store, accounts, lists, pending, database_path, data_lock, recovered)) => Self {
                picker: None,
                returning_to_date: None,
                filter: TaskFilter::All,
                badges: Default::default(),
                local_counts: HashMap::new(),
                statuses: StatusDefinition::defaults(),
                status_editor: Default::default(),
                startup: Default::default(),
                updates: Default::default(),
                runtime: runtime::Preferences::load(database_path.parent().unwrap()),
                screen: Screen::Tasks,
                sidebar_hidden: false,
                store: Some(store),
                accounts,
                lists,
                selected_list: None,
                selected_task: None,
                tasks: Vec::new(),
                page: 0,
                has_next: false,
                pending,
                error: None,
                preferences: Default::default(),
                bulk: None,
                editor: Default::default(),
                sorting: Default::default(),
                subtask_input: None,
                task_input: None,
                recurrence_date_input: None,
                recurrence_count_input: None,
                recurrence_form_list: None,
                frequency: "DAILY",
                search_input: None,
                collection: None,
                search_results: None,
                search_truncated: false,
                search_loading: false,
                search_generation: 0,
                list_input: None,
                sharing: None,
                server_input: None,
                manual_inputs: None,
                remote_input: None,
                due_input: None,
                description_input: None,
                reminder_input: None,
                database_path: Some(database_path),
                data_lock: Some(data_lock),
                login_status: (recovered > 0)
                    .then(|| format!("{recovered} interrupted uploads need verification.")),
                adding_account: false,
                login_in_progress: false,
                discovery_in_progress: false,
                removal_confirmation: None,
                reminder_clear_confirmation: None,
                removing_account: None,
                remote_views: HashMap::new(),
                view_generation: HashMap::new(),
                remote_loading: HashSet::new(),
                sync_loading: HashSet::new(),
                list_attempts: HashMap::new(),
                list_review: None,
                sync_status: HashMap::new(),
                selected_remote: None,
                editing_remote: false,
                editing_due: false,
                editing_description: false,
                editing_reminder: false,
                reminder_edit_expected: None,
                reminders_loading: false,
                notification_status: None,
                confirm_remote_delete: false,
                scheduler: Scheduler::default(),
            },
            Err(error) => Self {
                picker: None,
                returning_to_date: None,
                filter: TaskFilter::All,
                badges: Default::default(),
                local_counts: HashMap::new(),
                statuses: StatusDefinition::defaults(),
                status_editor: Default::default(),
                startup: Default::default(),
                updates: Default::default(),
                runtime: Default::default(),
                screen: Screen::Tasks,
                sidebar_hidden: false,
                store: None,
                accounts: Vec::new(),
                lists: Vec::new(),
                selected_list: None,
                selected_task: None,
                tasks: Vec::new(),
                page: 0,
                has_next: false,
                pending: 0,
                error: Some(error),
                preferences: Default::default(),
                bulk: None,
                editor: Default::default(),
                sorting: Default::default(),
                subtask_input: None,
                task_input: None,
                recurrence_date_input: None,
                recurrence_count_input: None,
                recurrence_form_list: None,
                frequency: "DAILY",
                search_input: None,
                collection: None,
                search_results: None,
                search_truncated: false,
                search_loading: false,
                search_generation: 0,
                list_input: None,
                sharing: None,
                server_input: None,
                manual_inputs: None,
                remote_input: None,
                due_input: None,
                description_input: None,
                reminder_input: None,
                database_path: None,
                data_lock: None,
                login_status: None,
                adding_account: false,
                login_in_progress: false,
                discovery_in_progress: false,
                removal_confirmation: None,
                reminder_clear_confirmation: None,
                removing_account: None,
                remote_views: HashMap::new(),
                view_generation: HashMap::new(),
                remote_loading: HashSet::new(),
                sync_loading: HashSet::new(),
                list_attempts: HashMap::new(),
                list_review: None,
                sync_status: HashMap::new(),
                selected_remote: None,
                editing_remote: false,
                editing_due: false,
                editing_description: false,
                editing_reminder: false,
                reminder_edit_expected: None,
                reminders_loading: false,
                notification_status: None,
                confirm_remote_delete: false,
                scheduler: Scheduler::default(),
            },
        };
        if let Some(path) = state.database_path.as_deref() {
            state.preferences = collections::Preferences::load(path)
        }
        if let Some(store) = &state.store {
            match store.status_definitions() {
                Ok(statuses) => state.statuses = statuses,
                Err(error) => state.error = Some(format!("Could not load statuses: {error}")),
            }
        }
        if let Some(first) = state
            .lists
            .iter()
            .find(|l| l.id == state.preferences.default_list)
            .or_else(|| state.lists.first())
        {
            state.filter = TaskFilter::All;
            state.selected_list = Some(first.id.clone());
            state.load_page(0);
        }
        state
    }

    fn start_reminder_scheduler(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                if this
                    .update(cx, |state, cx| state.poll_local_reminders(cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(20))
                    .await;
            }
        })
        .detach();
    }

    fn poll_local_reminders(&mut self, cx: &mut Context<Self>) {
        if self.reminders_loading || self.removing_account.is_some() {
            return;
        }
        match self.store.as_ref().map(Store::notification_settings) {
            Some(Ok(settings)) if settings.enabled => {}
            Some(Ok(_)) | None => return,
            Some(Err(error)) => {
                self.error = Some(format!("Could not read notification settings: {error}"));
                cx.notify();
                return;
            }
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            return;
        };
        self.reminders_loading = true;
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = Store::open(path)
                .map_err(|e| e.to_string())
                .and_then(|store| inspect_due_reminders(&store, chrono::Utc::now().timestamp()));
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.reminders_loading = false;
                    match result {
                        Ok(reminders) => {
                            if let Some(store) = state.store.as_mut() {
                                let settings = match store.notification_settings() {
                                    Ok(settings) if settings.enabled => settings,
                                    Ok(_) => {
                                        cx.notify();
                                        return;
                                    }
                                    Err(error) => {
                                        state.error = Some(format!(
                                            "Could not read notification settings: {error}"
                                        ));
                                        cx.notify();
                                        return;
                                    }
                                };
                                for (reminder, etag, completed, title) in reminders {
                                    if completed {
                                        if let Some(etag) = etag.as_deref()
                                            && let Err(error) = store
                                                .clear_completed_local_reminder(&reminder, etag)
                                        {
                                            state.error = Some(format!(
                                                "Could not clear completed reminder: {error}"
                                            ));
                                        }
                                        continue;
                                    }
                                    match store.claim_local_reminder(
                                        &reminder,
                                        chrono::Utc::now().timestamp(),
                                        etag.as_deref(),
                                    ) {
                                        Ok(true) => {
                                            let (notification_title, body) = notification_text(
                                                settings.privacy_mode,
                                                &reminder.list_title,
                                                &title,
                                            );
                                            cx.show_system_notification(gpui::SystemNotification {
                                                tag: format!(
                                                    "task-{}-{}",
                                                    reminder.task_id, reminder.revision
                                                )
                                                .into(),
                                                title: notification_title.into(),
                                                body: body.into(),
                                                actions: vec![
                                                    gpui::SystemNotificationAction {
                                                        id: "complete".into(),
                                                        label: "Complete".into(),
                                                    },
                                                    gpui::SystemNotificationAction {
                                                        id: "snooze-5".into(),
                                                        label: "Snooze 5 minutes".into(),
                                                    },
                                                    gpui::SystemNotificationAction {
                                                        id: "snooze-15".into(),
                                                        label: "Snooze 15 minutes".into(),
                                                    },
                                                    gpui::SystemNotificationAction {
                                                        id: "snooze-30".into(),
                                                        label: "Snooze 30 minutes".into(),
                                                    },
                                                    gpui::SystemNotificationAction {
                                                        id: "snooze-60".into(),
                                                        label: "Snooze 1 hour".into(),
                                                    },
                                                ],
                                            })
                                        }
                                        Ok(false) => {}
                                        Err(error) => {
                                            state.error = Some(format!(
                                                "Could not request reminder notification: {error}"
                                            ))
                                        }
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            state.error = Some(format!("Could not check reminders: {error}"))
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn sync_in_progress(&self) -> bool {
        self.discovery_in_progress
            || !self.remote_loading.is_empty()
            || !self.sync_loading.is_empty()
    }

    fn scheduler_tick(&mut self, cx: &mut Context<Self>) {
        self.refresh_badges(cx);
        if self.store.is_none() || self.removing_account.is_some() || self.sync_in_progress() {
            return;
        }
        for list in self.lists.iter().filter(|list| list.local_only) {
            match self
                .store
                .as_ref()
                .unwrap()
                .pending_mutations(&list.account_id)
            {
                Ok(mutations) => {
                    if let Some(operation) = mutations
                        .iter()
                        .find(|op| op.kind == "create_list" && op.entity_id == list.id)
                    {
                        if operation.state == "unknown" {
                            self.sync_status.insert(
                                list.id.clone(),
                                "List creation needs review; it will not be retried automatically."
                                    .into(),
                            );
                        } else if (operation.state == "pending" || operation.state == "prepared")
                            && self.list_attempts.get(&list.id).is_none_or(|last| {
                                last.elapsed() >= std::time::Duration::from_secs(300)
                            })
                        {
                            self.start_list_creation(list.clone(), operation.id.clone(), cx);
                            return;
                        }
                    }
                }
                Err(error) => {
                    self.error = Some(format!("Could not inspect pending lists: {error}"));
                    cx.notify();
                    return;
                }
            }
        }
        let ids: Vec<_> = self
            .lists
            .iter()
            .filter(|list| !list.local_only)
            .map(|list| list.id.clone())
            .collect();
        let Some((id, sync_turn)) = self.scheduler.next(&ids) else {
            return;
        };
        let Some(list) = self.lists.iter().find(|list| list.id == id).cloned() else {
            return;
        };
        let actionable = match self
            .store
            .as_ref()
            .unwrap()
            .has_actionable_changes(&list.account_id, &list.id)
        {
            Ok(value) => value,
            Err(error) => {
                self.error = Some(format!("Could not inspect pending changes: {error}"));
                cx.notify();
                return;
            }
        };
        if sync_turn && actionable {
            self.sync_creations(list, cx);
        } else {
            self.load_remote(list, cx);
        }
    }

    fn start_list_creation(&mut self, list: TaskList, operation: String, cx: &mut Context<Self>) {
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            return;
        };
        self.sync_loading.insert(list.id.clone());
        self.list_attempts
            .insert(list.id.clone(), std::time::Instant::now());
        self.sync_status
            .insert(list.id.clone(), "Creating list on server…".into());
        let list_id = list.id.clone();
        let account_id = list.account_id.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<_, String> {
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                let password = read_password(&account_id).map_err(|e| e.to_string())?;
                tasks_sync::sync_list_creation(&mut store, &account_id, &operation, false, password)
                    .map_err(|e| e.to_string())
            })();
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.sync_loading.remove(&list_id);
                    let confirmed = matches!(result, Ok(tasks_sync::CreationOutcome::Confirmed));
                    let status = match result {
                        Ok(tasks_sync::CreationOutcome::Confirmed) => {
                            "List created; refreshing permissions.".to_owned()
                        }
                        Ok(_) => {
                            "List creation needs review; it will not be retried automatically."
                                .to_owned()
                        }
                        Err(error) => {
                            format!("List creation stopped: {error}. Local data was retained.")
                        }
                    };
                    state.sync_status.insert(list_id.clone(), status);
                    if let Some(store) = state.store.as_ref() {
                        match store.lists(&list.account_id) {
                            Ok(lists) => {
                                state
                                    .lists
                                    .retain(|entry| entry.account_id != list.account_id);
                                state.lists.extend(lists);
                            }
                            Err(error) => {
                                state.error = Some(format!("Could not refresh lists: {error}"))
                            }
                        }
                        if let Ok(count) = store.pending_count() {
                            state.pending = count;
                        }
                    }
                    if confirmed {
                        if state.selected_list.as_deref() == Some(list_id.as_str())
                            && !state.editing_remote
                            && !state.editing_due
                            && !state.editing_description
                            && !state.editing_reminder
                        {
                            state.load_page(state.page);
                        }
                        if let Some(account) = state
                            .accounts
                            .iter()
                            .find(|account| account.id == list.account_id)
                            .cloned()
                        {
                            state.start_discovery(account, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn review_list_creation(
        &mut self,
        list: TaskList,
        operation: String,
        confirm: Option<tasks_caldav::TaskList>,
        retry: bool,
        cx: &mut Context<Self>,
    ) {
        if self.removing_account.is_some()
            || self.discovery_in_progress
            || !self.sync_loading.is_empty()
            || !self.remote_loading.is_empty()
        {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        let confirming = confirm.is_some();
        self.sync_loading.insert(list.id.clone());
        self.sync_status.insert(
            list.id.clone(),
            if confirming || retry {
                "Verifying the server list…"
            } else {
                "Inspecting the server list…"
            }
            .into(),
        );
        let worker_list = list.clone();
        let worker_operation = operation.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<Option<tasks_caldav::TaskList>, String> {
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                let password = read_password(&worker_list.account_id).map_err(|e| e.to_string())?;
                if retry {
                    tasks_sync::retry_missing_list_creation(
                        &mut store,
                        &worker_list.account_id,
                        &worker_operation,
                        false,
                        password,
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(None)
                } else if let Some(expected) = confirm {
                    tasks_sync::confirm_unknown_list_creation(
                        &mut store,
                        &worker_list.account_id,
                        &worker_operation,
                        false,
                        password,
                        &expected,
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(Some(expected))
                } else {
                    tasks_sync::inspect_unknown_list_creation(
                        &store,
                        &worker_list.account_id,
                        &worker_operation,
                        false,
                        password,
                    )
                    .map_err(|e| e.to_string())
                }
            })();
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.sync_loading.remove(&list.id);
                    match result {
                        Ok(Some(observed)) if !confirming => {
                            state.sync_status.insert(
                                list.id.clone(),
                                "Review the server list before connecting it.".into(),
                            );
                            state.list_review = Some(ListReview {
                                list: list.clone(),
                                operation: operation.clone(),
                                observed: Some(observed),
                            });
                        }
                        Ok(Some(_)) => {
                            state.list_review = None;
                            state.sync_status.insert(
                                list.id.clone(),
                                "List connected; refreshing permissions.".into(),
                            );
                            if let Some(store) = state.store.as_ref() {
                                match store.lists(&list.account_id) {
                                    Ok(lists) => {
                                        state
                                            .lists
                                            .retain(|entry| entry.account_id != list.account_id);
                                        state.lists.extend(lists);
                                    }
                                    Err(error) => {
                                        state.error = Some(format!(
                                            "List connected, but refresh failed: {error}"
                                        ))
                                    }
                                }
                                if let Ok(count) = store.pending_count() {
                                    state.pending = count;
                                }
                            }
                            if state.selected_list.as_deref() == Some(list.id.as_str())
                                && !state.editing_remote
                                && !state.editing_due
                                && !state.editing_description
                                && !state.editing_reminder
                            {
                                state.load_page(state.page);
                            }
                            if let Some(account) = state
                                .accounts
                                .iter()
                                .find(|a| a.id == list.account_id)
                                .cloned()
                            {
                                state.start_discovery(account, cx);
                            }
                        }
                        Ok(None) if retry => {
                            state.list_review = None;
                            state.list_attempts.remove(&list.id);
                            if let Some(store) = state.store.as_ref()
                                && let Ok(count) = store.pending_count()
                            {
                                state.pending = count;
                            }
                            state
                                .sync_status
                                .insert(list.id.clone(), "Conditional retry queued.".into());
                            state.scheduler_tick(cx);
                        }
                        Ok(None) => {
                            state.list_review = Some(ListReview {
                                list: list.clone(),
                                operation: operation.clone(),
                                observed: None,
                            });
                            state.sync_status.insert(
                                list.id.clone(),
                                "The server did not show this list. Local data is retained.".into(),
                            );
                        }
                        Err(error) => {
                            state.list_review = None;
                            state.sync_status.insert(
                                list.id.clone(),
                                format!("Could not review list: {error}. Local data is retained."),
                            );
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn load_remote(&mut self, list: TaskList, cx: &mut Context<Self>) {
        if self.removing_account.is_some()
            || list.local_only
            || self.sync_loading.contains(&list.id)
            || !self.remote_loading.insert(list.id.clone())
        {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.remote_loading.remove(&list.id);
            self.error = Some("Local database is unavailable".into());
            return;
        };
        let list_id = list.id.clone();
        let generation = *self.view_generation.get(&list_id).unwrap_or(&0);
        let (sender, receiver) = async_channel::unbounded();
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<RemoteView, String> {
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                if let Ok(cached) = remote_view(&store, &list.id) {
                    let _ = sender.send_blocking(RemoteEvent::Cached(cached));
                }
                let password = read_password(&list.account_id).map_err(|e| e.to_string())?;
                tasks_sync::capture_remote_tasks(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    password,
                )
                .map_err(|e| e.to_string())?;
                remote_view(&store, &list.id)
            })();
            let _ = sender.send_blocking(RemoteEvent::Finished(result));
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update(cx, |state, cx| {
                        match event {
                            RemoteEvent::Cached(view) => {
                                if state.view_generation.get(&list_id).copied().unwrap_or(0)
                                    == generation
                                {
                                    state.remote_views.insert(list_id.clone(), view);
                                }
                            }
                            RemoteEvent::Finished(result) => {
                                state.remote_loading.remove(&list_id);
                                match result {
                                    Ok(view) => {
                                        if state.view_generation.get(&list_id).copied().unwrap_or(0)
                                            == generation
                                        {
                                            state.remote_views.insert(list_id.clone(), view);
                                        }
                                        if !state.editor.busy()
                                            && !state.editing_remote
                                            && !state.editing_due
                                            && !state.editing_description
                                            && !state.editing_reminder
                                            && state.selected_list.as_deref()
                                                == Some(list_id.as_str())
                                        {
                                            state.restore_remote_selection(&list_id);
                                        }
                                    }
                                    Err(error) => {
                                        state
                                            .remote_views
                                            .entry(list_id.clone())
                                            .or_default()
                                            .error = Some(error);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn sync_creations(&mut self, list: TaskList, cx: &mut Context<Self>) {
        if self.removing_account.is_some()
            || list.local_only
            || self.remote_loading.contains(&list.id)
            || !self.sync_loading.insert(list.id.clone())
        {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.sync_loading.remove(&list.id);
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        self.sync_status
            .insert(list.id.clone(), "Sending queued changes…".into());
        let list_id = list.id.clone();
        let generation = *self.view_generation.get(&list_id).unwrap_or(&0);
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<_, String> {
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                let password =
                    Zeroizing::new(read_password(&list.account_id).map_err(|e| e.to_string())?);
                let destinations: HashSet<_> = store
                    .property_drafts(&list.id)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter(|d| d.list_id == list.id)
                    .filter_map(|d| d.destination)
                    .collect();
                let properties = tasks_sync::sync_list_properties(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let creations = tasks_sync::sync_list_creations(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let summaries = tasks_sync::sync_list_summaries(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let descriptions = tasks_sync::sync_list_descriptions(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let completions = tasks_sync::sync_list_completions(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let priorities = tasks_sync::sync_list_priorities(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let due_dates = tasks_sync::sync_list_due_dates(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let deletions = tasks_sync::sync_list_deletions(
                    &mut store,
                    &list.account_id,
                    &list.id,
                    false,
                    &password,
                );
                let batch = match (
                    creations,
                    summaries,
                    descriptions,
                    completions,
                    priorities,
                    due_dates,
                    deletions,
                ) {
                    (
                        Ok(mut creations),
                        Ok(summaries),
                        Ok(descriptions),
                        Ok(completions),
                        Ok(priorities),
                        Ok(due_dates),
                        Ok(deletions),
                    ) => {
                        creations.confirmed += summaries.confirmed;
                        creations.unresolved += summaries.unresolved;
                        creations.skipped += summaries.skipped;
                        creations.confirmed += descriptions.confirmed;
                        creations.unresolved += descriptions.unresolved;
                        creations.skipped += descriptions.skipped;
                        creations.confirmed += completions.confirmed;
                        creations.unresolved += completions.unresolved;
                        creations.skipped += completions.skipped;
                        creations.confirmed += priorities.confirmed;
                        creations.unresolved += priorities.unresolved;
                        creations.skipped += priorities.skipped;
                        creations.confirmed += due_dates.confirmed;
                        creations.unresolved += due_dates.unresolved;
                        creations.skipped += due_dates.skipped;
                        creations.confirmed += deletions.confirmed;
                        creations.unresolved += deletions.unresolved;
                        creations.skipped += deletions.skipped;
                        Ok(creations)
                    }
                    (Err(error), _, _, _, _, _, _)
                    | (_, Err(error), _, _, _, _, _)
                    | (_, _, Err(error), _, _, _, _)
                    | (_, _, _, Err(error), _, _, _)
                    | (_, _, _, _, Err(error), _, _)
                    | (_, _, _, _, _, Err(error), _)
                    | (_, _, _, _, _, _, Err(error)) => Err(error.to_string()),
                };
                let batch = batch.and_then(|mut batch| {
                    let edits = properties.map_err(|e| e.to_string())?;
                    batch.confirmed += edits.confirmed;
                    batch.unresolved += edits.unresolved;
                    Ok(batch)
                });
                let view = remote_view(&store, &list.id).map_err(|e| e.to_string())?;
                Ok((batch, view, destinations))
            })();
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.sync_loading.remove(&list_id);
                    match result {
                        Ok((batch, view, destinations)) => {
                            for id in destinations {
                                *state.view_generation.entry(id.clone()).or_default() += 1;
                                if let Some(store) = &state.store
                                    && let Ok(view) = remote_view(store, &id)
                                {
                                    state.remote_views.insert(id.clone(), view);
                                    if state.selected_list.as_ref() == Some(&id)
                                        && !state.editor.busy()
                                        && !state.editing_remote
                                        && !state.editing_description
                                        && !state.editing_reminder
                                        && !state.editing_due
                                    {
                                        state.restore_remote_selection(&id);
                                    }
                                }
                            }
                            if state.view_generation.get(&list_id).copied().unwrap_or(0)
                                == generation
                            {
                                state.remote_views.insert(list_id.clone(), view);
                            } else if let Some(store) = &state.store {
                                // This upload crossed a newer edit. Read its current overlay, never the older worker result.
                                if let Ok(fresh) = remote_view(store, &list_id) {
                                    state.remote_views.insert(list_id.clone(), fresh);
                                }
                            }
                            if let Some(store) = &state.store
                                && let Ok(count) = store.pending_count()
                            {
                                state.pending = count;
                            }
                            if !state.editor.busy()
                                && !state.editing_remote
                                && !state.editing_due
                                && !state.editing_description
                                && !state.editing_reminder
                                && state.selected_list.as_deref() == Some(list_id.as_str())
                            {
                                if state.selected_task.is_none() {
                                    state.load_page(state.page);
                                }
                                state.restore_remote_selection(&list_id);
                            }
                            let status = match batch {
                                Ok(batch) => format!(
                                    "{} sent or verified; {} need review; {} skipped.",
                                    batch.confirmed, batch.unresolved, batch.skipped
                                ),
                                Err(error) => {
                                    format!("Sync stopped: {error}. Pending changes were retained.")
                                }
                            };
                            state.sync_status.insert(list_id.clone(), status);
                        }
                        Err(error) => {
                            state.sync_status.insert(
                                list_id.clone(),
                                format!("Sync stopped: {error}. Pending changes were retained."),
                            );
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn start_login(&mut self, request: LoginRequest, cx: &mut Context<Self>) {
        if self.login_in_progress || self.discovery_in_progress || self.removing_account.is_some() {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        self.login_in_progress = true;
        self.login_status = Some("Connecting to Nextcloud…".into());
        self.error = None;
        let (sender, receiver) = async_channel::unbounded();
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<(String, bool), String> {
                if let LoginRequest::Manual(url, username, password) = request {
                    let server = ServerUrl::parse(url.trim(), false).map_err(|e| e.to_string())?;
                    if username.trim().is_empty() || password.is_empty() {
                        return Err("Enter a username and app password".into());
                    }
                    let mut store = Store::open(path).map_err(|e| e.to_string())?;
                    tasks_accounts::check_new_account(&store, &server, &username)
                        .map_err(|e| e.to_string())?;
                    let client = CalDav::new(&server, username.trim(), password.to_string())
                        .map_err(|e| e.to_string())?;
                    client.discover().map_err(|e| e.to_string())?;
                    let id = tasks_accounts::add_with_app_password(
                        &mut store,
                        server.as_str(),
                        false,
                        username.trim(),
                        &password,
                    )
                    .map_err(|e| e.to_string())?;
                    return Ok((id, false));
                }
                let mut account = match request {
                    LoginRequest::Add(url) => PendingAccount::start(url.trim(), false),
                    LoginRequest::Reauthenticate(account) => {
                        PendingAccount::reauthenticate(account)
                    }
                    LoginRequest::Manual(..) => unreachable!(),
                }
                .map_err(|error| error.to_string())?;
                if sender
                    .send_blocking(LoginEvent::Browser(account.browser_url().to_owned()))
                    .is_err()
                {
                    return Err("The sign-in window was closed".into());
                }
                let mut store = Store::open(path).map_err(|error| error.to_string())?;
                loop {
                    match account
                        .poll(&mut store)
                        .map_err(|error| error.to_string())?
                    {
                        Progress::Pending => std::thread::sleep(std::time::Duration::from_secs(1)),
                        Progress::Added(id) => return Ok((id, false)),
                        Progress::Reauthenticated(id) => return Ok((id, true)),
                    }
                    if sender.is_closed() {
                        return Err("The sign-in window was closed".into());
                    }
                }
            })();
            let _ = sender.send_blocking(LoginEvent::Finished(result));
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this.update(cx, |state, cx| {
                    match event {
                        LoginEvent::Browser(url) => {
                            cx.open_url(&url);
                            state.login_status = Some("Complete sign-in in your browser…".into());
                        }
                        LoginEvent::Finished(result) => {
                            state.login_in_progress = false;
                            match result {
                                Ok((id, reauthenticated)) => {
                                    state.adding_account=false; state.manual_inputs=None;
                                    state.login_status = Some(if reauthenticated { "Account reauthenticated." } else { "Account added." }.into());
                                    if let Some(store) = &state.store {
                                        match store.accounts() {
                                            Ok(accounts) => {
                                                let added = accounts.iter().find(|account| account.id == id).cloned();
                                                state.accounts = accounts;
                                                if let Some(account) = added {
                                                    if !reauthenticated {
                                                        state.restore_account_lists(&id, cx);
                                                    }
                                                    state.start_discovery(account, cx);
                                                }
                                            }
                                            Err(error) => state.error = Some(format!("Sign-in succeeded, but could not refresh accounts: {error}")),
                                        }
                                    }
                                }
                                Err(error) => {
                                    state.login_status = None;
                                    state.error = Some(format!("Sign-in failed: {error}"));
                                }
                            }
                        }
                    }
                    cx.notify();
                }).is_err() { break; }
            }
        }).detach();
        cx.notify();
    }

    fn restore_account_lists(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        match store.lists(id) {
            Ok(lists) => {
                self.lists.retain(|l| l.account_id != id);
                self.lists.extend(lists);
                if let Ok(count) = store.pending_count() {
                    self.pending = count;
                }
                if self.selected_list.is_none()
                    && let Some(first) = self
                        .lists
                        .iter()
                        .find(|l| l.id == self.preferences.default_list)
                        .or_else(|| self.lists.first())
                        .cloned()
                {
                    self.selected_list = Some(first.id.clone());
                    self.load_page(0);
                    self.load_remote(first, cx);
                }
            }
            Err(e) => self.error = Some(format!("Could not restore offline lists: {e}")),
        }
    }

    fn start_discovery(&mut self, account: Account, cx: &mut Context<Self>) {
        if self.discovery_in_progress
            || self.removing_account.is_some()
            || !self.sync_loading.is_empty()
        {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        self.discovery_in_progress = true;
        self.error = None;
        self.login_status = Some(format!("Finding lists for {}…", account.username));
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<usize, String> {
                let server =
                    ServerUrl::parse(&account.server_url, false).map_err(|e| e.to_string())?;
                let password = read_password(&account.id).map_err(|e| e.to_string())?;
                let client =
                    CalDav::new(&server, &account.username, password).map_err(|e| e.to_string())?;
                let lists = client.discover().map_err(|e| e.to_string())?;
                let names: Vec<_> = lists
                    .iter()
                    .map(|list| {
                        let name = list
                            .display_name
                            .as_deref()
                            .filter(|name| !name.trim().is_empty())
                            .unwrap_or("Unnamed list");
                        (
                            list.url.as_str(),
                            name,
                            list.can_create,
                            list.writable,
                            list.can_delete,
                        )
                    })
                    .collect();
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                store
                    .register_discovered_lists_with_delete(&account.id, &names)
                    .map_err(|e| e.to_string())?;
                Ok(lists.len())
            })();
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.discovery_in_progress = false;
                    match result {
                        Ok(count) => {
                            let refreshed = state.store.as_ref().map(|store| {
                                state
                                    .accounts
                                    .iter()
                                    .try_fold(Vec::new(), |mut all, account| {
                                        all.extend(store.lists(&account.id)?);
                                        Ok::<_, tasks_core::Error>(all)
                                    })
                            });
                            match refreshed {
                                Some(Ok(lists)) => {
                                    state.lists = lists;
                                    state.login_status = Some(format!("Found {count} task lists."));
                                    if state.selected_list.is_none()
                                        && let Some(first) = state.lists.first()
                                    {
                                        let first = first.clone();
                                        state.filter = TaskFilter::All;
                                        state.selected_list = Some(first.id.clone());
                                        state.load_page(0);
                                        state.load_remote(first, cx);
                                    }
                                }
                                Some(Err(error)) => {
                                    state.error =
                                        Some(format!("Lists saved, but could not refresh: {error}"))
                                }
                                None => state.error = Some("Local database is unavailable".into()),
                            }
                        }
                        Err(error) => {
                            state.login_status = None;
                            state.error = Some(format!("Could not find task lists: {error}"));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn remove_account(&mut self, account: Account, delete_cache: bool, cx: &mut Context<Self>) {
        if self.removing_account.is_some() {
            return;
        }
        if self.editor.busy()
            || self.editing_remote
            || self.sharing.as_ref().is_some_and(|view| view.busy)
            || self.editing_due
            || self.editing_description
            || self.editing_reminder
            || self.login_in_progress
            || self.discovery_in_progress
            || !self.remote_loading.is_empty()
            || !self.sync_loading.is_empty()
        {
            self.error = Some(
                "Finish the current edit or background operation before removing an account."
                    .into(),
            );
            cx.notify();
            return;
        }
        let Some(store) = &self.store else {
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        if delete_cache && let Err(error) = store.check_account_removal(&account.id) {
            self.error = Some(format!("Cannot remove account: {error}"));
            cx.notify();
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            cx.notify();
            return;
        };
        self.removing_account = Some(account.id.clone());
        self.error = None;
        let id = account.id.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = Store::open(path)
                .map_err(|error| error.to_string())
                .and_then(|mut store| {
                    if delete_cache {
                        tasks_accounts::remove_account(&mut store, &account)
                    } else {
                        tasks_accounts::sign_out(&mut store, &account)
                    }
                    .map_err(|error| error.to_string())
                });
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.removing_account = None;
                    match result {
                        Ok(()) => {
                            if state.sharing.as_ref().is_some_and(|view| view.list.account_id == id) { state.sharing = None; }
                            let removed_selection = state.lists.iter().any(|list| list.account_id == id && Some(list.id.as_str()) == state.selected_list.as_deref());
                            let removed_lists: Vec<_> = state.lists.iter().filter(|list| list.account_id == id).map(|list| list.id.clone()).collect();
                            for list in removed_lists {
                                state.remote_views.remove(&list);
                                state.view_generation.remove(&list);
                                state.sync_status.remove(&list);
                                state.scheduler.fetch_next.remove(&list);
                            }
                            state.accounts.retain(|account| account.id != id);
                            state.lists.retain(|list| list.account_id != id);
                            state.removal_confirmation = None;
                            state.search_generation = state.search_generation.wrapping_add(1);
                            state.search_results = None;
                            state.search_loading = false;
                            state.reminder_clear_confirmation = None;
                            state.login_status = Some(if delete_cache { "Signed out and deleted this account’s local sync." } else { "Signed out. Sign in with the same server and username to resume your offline tasks." }.into());
                            if removed_selection {
                                state.filter = TaskFilter::All;
                                state.selected_list = state.lists.first().map(|list| list.id.clone());
                                state.selected_task = None;
                                state.selected_remote = None;
                                state.tasks.clear();
                                state.local_counts.clear();
                                state.has_next = false;
                                if state.selected_list.is_some() { state.load_page(0); }
                            }
                            if let Some(store) = &state.store {
                                match store.pending_count() { Ok(count) => state.pending = count, Err(error) => state.error = Some(format!("Account removed, but status could not be refreshed: {error}")) }
                            }
                        }
                        Err(error) => state.error = Some(format!("Account removal failed: {error}")),
                    }
                    cx.notify();
                });
            }
        }).detach();
        cx.notify();
    }

    fn load_page(&mut self, page: u64) {
        let Some((store, list)) = self.store.as_ref().zip(self.selected_list.as_ref()) else {
            return;
        };
        if page.checked_mul(PAGE_SIZE).is_none() {
            self.error = Some("Page number is too large".into());
            return;
        }
        let is_remote = self
            .lists
            .iter()
            .any(|entry| entry.id == *list && !entry.local_only);
        let mut page = page;
        let page_result = store
            .task_filter_counts(list, is_remote)
            .and_then(|counts| {
                self.local_counts = counts;

                if self.filter != TaskFilter::All {
                    let remote_len = self
                        .remote_views
                        .get(list)
                        .map_or(0, |v| v.indices(self.filter).len() as u64);
                    page = page.min(
                        self.local_counts
                            .get(&self.filter)
                            .copied()
                            .unwrap_or_default()
                            .max(remote_len)
                            .saturating_sub(1)
                            / PAGE_SIZE,
                    );
                }
                store.filtered_tasks_page(
                    list,
                    (PAGE_SIZE + 1) as u32,
                    page * PAGE_SIZE,
                    is_remote,
                    self.filter,
                )
            });
        match page_result {
            Ok(mut tasks) => {
                self.has_next = tasks.len() > PAGE_SIZE as usize;
                tasks.truncate(PAGE_SIZE as usize);
                self.tasks = tasks;
                self.page = page;
                self.selected_task = None;
                self.error = None;
            }
            Err(e) => {
                self.tasks.clear();
                self.local_counts.clear();
                self.selected_task = None;
                self.has_next = false;
                self.error = Some(format!("Could not load tasks: {e}"));
            }
        }
    }

    fn toggle_selected_completion(&mut self) {
        if !self.can_change_selection() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let local = self
            .lists
            .iter()
            .any(|list| list.id == task.list_id && list.local_only);
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let completed_at =
            (!task.completed).then(|| chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string());
        let result = if local {
            store.set_local_task_completion(&task.id, task.completed, !task.completed)
        } else {
            store.set_unsent_creation_completion(&task.id, task.completed, completed_at.as_deref())
        };
        match result {
            Ok(()) => {
                match store.pending_count() {
                    Ok(count) => self.pending = count,
                    Err(error) => {
                        self.error = Some(format!(
                            "Task saved, but status could not be refreshed: {error}"
                        ));
                        return;
                    }
                }
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => self.error = Some(format!("Could not update task: {error}")),
        }
    }

    fn save_local_reminder(&mut self, value: &str) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let fire_at = match parse_local_reminder_time(value) {
            Ok(value) => value,
            Err(error) => {
                self.error = Some(error.into());
                return;
            }
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.set_local_reminder(&task.id, task.local_reminder_at, fire_at) {
            Ok(()) => {
                self.editing_reminder = false;
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => self.error = Some(format!("Could not save local reminder: {error}")),
        }
    }

    fn queue_server_reminder(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(task) = self.selected_remote.as_ref() else {
            return;
        };
        let Some(target) = properties::Target::remote(task) else {
            return;
        };
        let at = match parse_local_reminder_time(value) {
            Ok(Some(seconds)) => match chrono::DateTime::from_timestamp(seconds, 0) {
                Some(at) => Some(at),
                None => {
                    self.error = Some("Reminder time is out of range".into());
                    return;
                }
            },
            Ok(None) => None,
            Err(error) => {
                self.error = Some(error.into());
                return;
            }
        };
        self.apply_action(
            target,
            properties::Action::Reminder(task.todo.uid.clone(), at),
            cx,
        );
    }

    fn process_server_reminder(&mut self, list: TaskList, id: String, cx: &mut Context<Self>) {
        if !self.allow_mutation()
            || !self.sync_loading.is_empty()
            || !self.remote_loading.is_empty()
        {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            self.error = Some("Local database is unavailable".into());
            return;
        };
        self.sync_loading.insert(list.id.clone());
        self.sync_status
            .insert(list.id.clone(), "Checking server reminder request…".into());
        let worker_list = list.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<_, String> {
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                let password = read_password(&worker_list.account_id).map_err(|e| e.to_string())?;
                tasks_sync::process_server_reminder(
                    &mut store,
                    &worker_list.account_id,
                    &worker_list.id,
                    &id,
                    false,
                    password,
                )
                .map_err(|e| e.to_string())
            })();
            let _ = sender.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = receiver.recv().await {
                let _ = this.update(cx, |state, cx| {
                    state.sync_loading.remove(&list.id);
                    state.editing_reminder = false;
                    state.reminder_edit_expected = None;
                    let message = match result {
                        Ok(tasks_sync::CreationOutcome::Confirmed) => "Server reminder sent; refreshing the task.".to_owned(),
                        Ok(tasks_sync::CreationOutcome::NeedsReconciliation) => "Server response uncertain. Review the saved request before taking further action.".to_owned(),
                        Ok(tasks_sync::CreationOutcome::Conflict) => "Server changed or response conflicted. Review the saved request before taking further action.".to_owned(),
                        Ok(tasks_sync::CreationOutcome::Rejected(code)) => format!("Server rejected the reminder (HTTP {code}); review the saved request."),
                        Err(error) => format!("Could not send server reminder: {error}"),
                    };
                    state.sync_status.insert(list.id.clone(), message);
                    if let Some(store) = &state.store && let Ok(count) = store.pending_count() { state.pending = count; }
                    state.load_remote(list, cx);
                    cx.notify();
                });
            }
        }).detach();
    }

    fn save_remote_reminder(&mut self, value: &str) {
        if !self.allow_mutation() {
            return;
        }
        let Some(expected) = self.reminder_edit_expected else {
            return;
        };
        let Some(task) = self.selected_remote.clone() else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let fire_at = match parse_local_reminder_time(value) {
            Ok(value) => value,
            Err(error) => {
                self.error = Some(error.into());
                return;
            }
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::set_linked_remote_reminder(
            store,
            &list.account_id,
            &list.id,
            &task.url,
            &task.etag,
            &task.todo.uid,
            expected,
            fire_at,
        ) {
            Ok(()) => {
                self.editing_reminder = false;
                self.reminder_edit_expected = None;
                self.error = None;
            }
            Err(error) => self.error = Some(format!("Could not save local reminder: {error}")),
        }
    }

    fn save_local_description(&mut self, value: &str) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.set_unsent_task_description(&task.id, &task.description, value) {
            Ok(()) => {
                self.editing_description = false;
                if let Ok(count) = store.pending_count() {
                    self.pending = count;
                }
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => self.error = Some(format!("Could not save description: {error}")),
        }
    }

    fn save_local_due_date(&mut self, value: &str) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let due_date = (!value.trim().is_empty()).then_some(value.trim());
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.set_unsent_task_due_date(&task.id, task.due_date.as_deref(), due_date) {
            Ok(()) => {
                self.editing_due = false;
                if let Ok(count) = store.pending_count() {
                    self.pending = count;
                }
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => {
                self.error = Some(format!(
                    "Could not save due date: {error}. Use YYYY-MM-DD or leave it empty."
                ))
            }
        }
    }

    fn save_local_recurrence(&mut self, rule: Option<&str>) {
        if !self.allow_mutation() || !self.can_change_selection() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.set_unsent_task_recurrence(&task.id, task.recurrence_rule.as_deref(), rule) {
            Ok(()) => {
                self.error = None;
                if let Ok(count) = store.pending_count() {
                    self.pending = count;
                }
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => self.error = Some(format!("Could not save recurrence: {error}")),
        }
    }

    fn save_local_title(&mut self, title: &str) {
        if !self.allow_mutation() {
            return;
        }
        self.confirm_remote_delete = false;
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let local = self
            .lists
            .iter()
            .any(|list| list.id == task.list_id && list.local_only);
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let result = if local {
            store.set_local_task_title(&task.id, &task.title, title)
        } else {
            store.edit_unsent_creation_title(&task.id, &task.title, title)
        };
        match result {
            Ok(()) => {
                self.editing_remote = false;
                match store.pending_count() {
                    Ok(count) => self.pending = count,
                    Err(error) => {
                        self.error = Some(format!(
                            "Task saved, but status could not be refreshed: {error}"
                        ));
                        return;
                    }
                }
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => {
                self.error = Some(format!(
                    "Could not update task: {error}. An upload already in flight must finish before this task can be edited."
                ))
            }
        }
    }

    fn cancel_selected_creation(&mut self) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let local = self
            .lists
            .iter()
            .any(|list| list.id == task.list_id && list.local_only);
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let result = if local {
            store.delete_local_task(&task)
        } else {
            store.cancel_unsent_creation(&task)
        };
        match result {
            Ok(()) => {
                self.confirm_remote_delete = false;
                let refresh = (if local {
                    store.task_count(&task.list_id)
                } else {
                    store.unuploaded_task_count(&task.list_id)
                })
                .and_then(|count| store.pending_count().map(|pending| (count, pending)));
                match refresh {
                    Ok((count, pending)) => {
                        self.pending = pending;
                        self.load_page(self.page.min(count.saturating_sub(1) / PAGE_SIZE));
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "Task removed, but the list could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!(
                    "Could not remove task: {error}. An upload already in flight must finish first."
                ))
            }
        }
    }

    /// Returns true only once the local transaction has committed.
    fn create_local_list(&mut self, account_id: &str, title: &str) -> bool {
        if !self.can_change_selection() {
            return false;
        }
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        let id = match store.create_list(account_id, title) {
            Ok(id) => id,
            Err(error) => {
                self.error = Some(format!("Could not create list: {error}"));
                return false;
            }
        };
        match store.lists(account_id) {
            Ok(lists) => {
                self.lists.retain(|entry| entry.account_id != account_id);
                self.lists.extend(lists);
            }
            Err(error) => {
                self.error = Some(format!("List saved, but could not refresh: {error}"));
                return true;
            }
        }
        if let Ok(count) = store.pending_count() {
            self.pending = count;
        }
        self.filter = TaskFilter::All;
        self.selected_list = Some(id.clone());
        self.selected_remote = None;
        self.load_page(0);
        self.sync_status
            .insert(id, "Saved locally; waiting to create on server.".into());
        true
    }

    fn create_local_task(&mut self, title: &str) -> bool {
        if self
            .bulk
            .as_ref()
            .is_some_and(|(id, _)| Some(id) == self.selected_list.as_ref())
        {
            return false;
        }
        self.create_titles(&[title])
    }
    fn create_titles(&mut self, titles: &[&str]) -> bool {
        if self.recurrence_form_list.is_some() {
            return false;
        }
        if !self.can_change_selection() {
            return false;
        }
        let Some(list_id) = self.selected_list.clone() else {
            return false;
        };
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        if let Err(error) = store.create_tasks(&list_id, titles) {
            self.error = Some(format!("Could not create task: {error}"));
            return false;
        }
        let remote = self
            .lists
            .iter()
            .any(|list| list.id == list_id && !list.local_only);
        let refresh = (if remote {
            store.unuploaded_task_count(&list_id)
        } else {
            store.task_count(&list_id)
        })
        .and_then(|count| store.pending_count().map(|pending| (count, pending)));
        match refresh {
            Ok((count, pending)) => {
                self.pending = pending;
                self.filter = TaskFilter::All;
                self.load_page(count.saturating_sub(1) / PAGE_SIZE);
            }
            Err(error) => {
                self.error = Some(format!(
                    "Task saved, but the list could not be refreshed: {error}"
                ))
            }
        }
        true
    }

    fn create_recurring_task(&mut self, title: &str, date: &str, count: &str) -> bool {
        if !self.can_change_selection() {
            return false;
        }
        let count = match validate_recurrence_form(title, date, count) {
            Ok(count) => count,
            Err(error) => {
                self.error = Some(error.into());
                return false;
            }
        };
        let Some(list_id) = self.selected_list.clone() else {
            return false;
        };
        if self.recurrence_form_list.as_deref() != Some(list_id.as_str()) {
            self.error = Some("The selected list changed. Cancel and reopen the form.".into());
            return false;
        }
        let frequency = self.frequency;
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        match store.create_recurring_task(&list_id, title, date, frequency, count) {
            Ok(_) => {
                self.recurrence_form_list = None;
                self.error = None;
                let count = store.unuploaded_task_count(&list_id).unwrap_or(1);
                self.pending = store.pending_count().unwrap_or(self.pending);
                self.filter = TaskFilter::All;
                self.load_page(count.saturating_sub(1) / PAGE_SIZE);
                true
            }
            Err(error) => {
                self.error = Some(format!("Could not create recurring task: {error}"));
                false
            }
        }
    }

    fn create_local_subtask(&mut self, title: &str) -> bool {
        if !self.can_change_selection() {
            return false;
        }
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return false;
        };
        let local_parent = self.selected_task.clone();
        let remote_parent = self.selected_remote.clone();
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        let result = if let Some(parent) = local_parent.filter(|parent| parent.list_id == list.id) {
            store
                .create_local_subtask(&list.id, &parent.id, title)
                .map_err(|error| error.to_string())
        } else if let Some(parent) = remote_parent.filter(|parent| {
            !parent.unavailable
                && parent.deletion_id.is_none()
                && parent.todo.recurrence_id.is_none()
        }) {
            tasks_sync::queue_remote_subtask(
                store,
                &list.account_id,
                &list.id,
                &parent.url,
                &parent.etag,
                &parent.todo.uid,
                title,
            )
            .map_err(|error| error.to_string())
        } else {
            return false;
        };
        if let Err(error) = result {
            self.error = Some(format!("Could not create subtask: {error}"));
            return false;
        }
        match store.pending_count() {
            Ok(pending) => {
                self.pending = pending;
                let parent = self.selected_task.clone();
                self.load_page(self.page);
                self.selected_task = parent;
            }
            Err(error) => {
                self.error = Some(format!(
                    "Subtask saved, but the list could not be refreshed: {error}"
                ))
            }
        }
        true
    }

    fn can_change_selection(&mut self) -> bool {
        if !self.allow_mutation() {
            false
        } else if self.editor.busy()
            || self.editing_remote
            || self.editing_due
            || self.editing_description
            || self.editing_reminder
        {
            self.error = Some("Save or cancel the current edit before changing tasks.".into());
            false
        } else {
            self.confirm_remote_delete = false;
            true
        }
    }

    fn change_remote_deletion(&mut self, cancel: bool) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_remote.clone() else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let result = if cancel {
            task.deletion_id
                .as_deref()
                .ok_or_else(|| "No queued deletion".to_owned())
                .and_then(|id| {
                    store
                        .cancel_remote_deletion(&list.account_id, id)
                        .map_err(|error| error.to_string())
                })
        } else {
            tasks_sync::queue_remote_deletion(
                store,
                &list.account_id,
                &list.id,
                &task.url,
                &task.etag,
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        };
        match result {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                self.confirm_remote_delete = false;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id, view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Deletion choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Deletion choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => self.error = Some(format!("Could not change queued deletion: {error}")),
        }
    }

    fn resolve_deletion(&mut self, resolution: SummaryResolution) {
        if !self.allow_mutation() {
            return;
        }
        let Some(conflict) = self
            .selected_remote
            .as_ref()
            .and_then(|task| task.deletion_conflict.clone())
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::resolve_deletion_conflict(
            store,
            &list.account_id,
            &list.id,
            &conflict.operation_id,
            &conflict.remote_etag,
            resolution,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                self.confirm_remote_delete = false;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id, view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not resolve deletion conflict: {error}"))
            }
        }
    }

    fn resolve_observed_deletion(&mut self, retry: bool) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_remote.clone() else {
            return;
        };
        let (Some(operation), Some(observation)) = (task.deletion_id, task.deletion_observation)
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let result = if retry {
            store.retry_unchanged_deletion(&list.account_id, &operation, &observation.id)
        } else {
            store.accept_missing_deletion(&list.account_id, &operation, &observation.id)
        };
        match result {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                self.confirm_remote_delete = false;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id, view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!(
                    "Could not accept the observation: {error}. Refresh the list and review it again."
                ))
            }
        }
    }

    // Keep the open editor and its list in sync without reparsing other calendars.
    fn show_saved_task(
        &mut self,
        list: &str,
        mut task: RemoteTask,
        update: impl FnOnce(&mut RemoteTask),
    ) {
        update(&mut task);
        *self.view_generation.entry(list.to_owned()).or_default() += 1;
        self.error = None;
        let Some(store) = &self.store else { return };
        match store.pending_count() {
            Ok(n) => self.pending = n,
            Err(e) => {
                self.error = Some(format!("Saved locally. Could not count pending edits. {e}"))
            }
        }
        if let Some(view) = self.remote_views.get_mut(list)
            && let Some(row) = view.tasks.iter_mut().find(|t| {
                t.url == task.url
                    && t.todo.uid == task.todo.uid
                    && t.todo.recurrence_id == task.todo.recurrence_id
            })
        {
            *row = task.clone();
        } else {
            match remote_view(store, list) {
                Ok(view) => {
                    self.remote_views.insert(list.to_owned(), view);
                }
                Err(e) => {
                    self.error = Some(format!("Saved locally. Could not refresh the list. {e}"))
                }
            }
        }
        self.selected_remote = Some(task);
    }

    fn save_remote_summary(&mut self, summary: &str) -> bool {
        if !self.allow_mutation() {
            return false;
        }
        let Some(task) = self.selected_remote.clone() else {
            return false;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return false;
        };
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        match tasks_sync::queue_remote_summary(
            store,
            &list.account_id,
            &list.id,
            &task.url,
            &task.etag,
            task.draft_revision,
            summary,
        ) {
            Ok(revision) => {
                self.editing_remote = false;
                self.show_saved_task(&list.id, task, |task| {
                    task.draft_revision = Some(revision);
                    task.todo.summary = Some(summary.to_owned());
                });
                true
            }
            Err(error) => {
                self.error = Some(format!("Could not save edit: {error}"));
                false
            }
        }
    }

    fn save_remote_description(&mut self, description: &str) -> bool {
        if !self.allow_mutation() {
            return false;
        }
        let Some(task) = self.selected_remote.clone() else {
            return false;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return false;
        };
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        match tasks_sync::queue_remote_description(
            store,
            &list.account_id,
            &list.id,
            &task.url,
            &task.etag,
            task.description_revision,
            description,
        ) {
            Ok(revision) => {
                self.editing_description = false;
                self.show_saved_task(&list.id, task, |task| {
                    task.description_revision = Some(revision);
                    task.todo.description =
                        (!description.is_empty()).then(|| description.to_owned());
                });
                true
            }
            Err(error) => {
                self.error = Some(format!("Could not save edit: {error}"));
                false
            }
        }
    }

    fn toggle_remote_completion(&mut self, cx: &mut Context<Self>) {
        if !self.allow_mutation() {
            return;
        }
        if !self.can_change_selection() {
            return;
        }
        let Some(task) = self.selected_remote.clone() else {
            return;
        };
        if task.completion_revision.is_none()
            && task.completion_conflict.is_none()
            && let Some(target) = properties::Target::remote(&task)
        {
            let next = if task.todo.status.as_deref() == Some("COMPLETED") {
                TaskFilter::Planned
            } else {
                TaskFilter::Done
            };
            self.apply_action(target, properties::Action::Status(next), cx);
            return;
        }
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let complete = task.todo.status.as_deref() != Some("COMPLETED");
        match tasks_sync::queue_remote_completion(
            store,
            &list.account_id,
            &list.id,
            &task.url,
            &task.etag,
            task.completion_revision,
            complete.then(chrono::Utc::now),
        ) {
            Ok(_) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id, view);
                        self.pending = pending;
                        self.error = None;
                        if self.filter != TaskFilter::All && self.page > 0 {
                            self.load_page(self.page);
                        }
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Completion saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Completion saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => self.error = Some(format!("Could not save completion: {error}")),
        }
        self.schedule_upload(cx);
    }

    fn set_remote_priority(&mut self, priority: u8) {
        if !self.can_change_selection() {
            return;
        }
        let Some(task) = self.selected_remote.clone() else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::queue_remote_priority(
            store,
            &list.account_id,
            &list.id,
            &task.url,
            &task.etag,
            task.priority_revision,
            priority,
        ) {
            Ok(revision) => {
                self.show_saved_task(&list.id, task, |task| {
                    task.priority_revision = Some(revision);
                    task.todo.priority = Some(tasks_ical::RawValue {
                        value: priority.to_string(),
                        parameters: vec![],
                    });
                });
            }
            Err(error) => self.error = Some(format!("Could not save priority: {error}")),
        }
    }

    fn set_remote_due_date(&mut self, value: &str) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_remote.clone() else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::queue_remote_due_date(
            store,
            &list.account_id,
            &list.id,
            &task.url,
            &task.etag,
            task.due_date_revision,
            (!value.trim().is_empty()).then_some(value.trim()),
        ) {
            Ok(revision) => {
                self.editing_due = false;
                self.show_saved_task(&list.id, task, |task| {
                    task.due_date_revision = Some(revision);
                    task.todo.due = (!value.trim().is_empty()).then(|| tasks_ical::RawValue {
                        value: value.trim().replace('-', ""),
                        parameters: vec![("VALUE".into(), vec!["DATE".into()])],
                    });
                });
            }
            Err(error) => self.error = Some(format!("Could not save due_date: {error}")),
        }
    }

    fn set_selected_task_priority(&mut self, priority: u8) {
        if !self.can_change_selection() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let local = self
            .lists
            .iter()
            .any(|list| list.id == task.list_id && list.local_only);
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let result = if local {
            store.set_local_task_priority(&task.id, task.priority, priority)
        } else {
            store.set_unsent_creation_priority(&task.id, task.priority, priority)
        };
        match result {
            Ok(()) => {
                match store.pending_count() {
                    Ok(count) => self.pending = count,
                    Err(error) => {
                        self.error = Some(format!(
                            "Priority saved, but status could not be refreshed: {error}"
                        ));
                        return;
                    }
                }
                self.load_page(self.page);
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => self.error = Some(format!("Could not update priority: {error}")),
        }
    }

    fn resolve_summary(&mut self, resolution: SummaryResolution) {
        if !self.allow_mutation() {
            return;
        }
        let Some(conflict) = self
            .selected_remote
            .as_ref()
            .and_then(|task| task.conflict.clone())
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::resolve_summary_conflict(
            store,
            &list.account_id,
            &list.id,
            &conflict.operation_id,
            &conflict.remote_etag,
            resolution,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id.clone(), view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => self.error = Some(format!("Could not resolve conflict: {error}")),
        }
    }

    fn resolve_description(&mut self, resolution: SummaryResolution) {
        if !self.allow_mutation() {
            return;
        }
        let Some(conflict) = self
            .selected_remote
            .as_ref()
            .and_then(|task| task.description_conflict.clone())
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::resolve_description_conflict(
            store,
            &list.account_id,
            &list.id,
            &conflict.operation_id,
            &conflict.remote_etag,
            resolution,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id.clone(), view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => self.error = Some(format!("Could not resolve conflict: {error}")),
        }
    }

    fn resolve_priority(&mut self, resolution: SummaryResolution) {
        if !self.allow_mutation() {
            return;
        }
        let Some(conflict) = self
            .selected_remote
            .as_ref()
            .and_then(|task| task.priority_conflict.clone())
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::resolve_priority_conflict(
            store,
            &list.account_id,
            &list.id,
            &conflict.operation_id,
            &conflict.remote_etag,
            resolution,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id.clone(), view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not resolve priority conflict: {error}"))
            }
        }
    }

    fn resolve_due_date(&mut self, resolution: SummaryResolution) {
        if !self.allow_mutation() {
            return;
        }
        let Some(conflict) = self
            .selected_remote
            .as_ref()
            .and_then(|task| task.due_date_conflict.clone())
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::resolve_due_date_conflict(
            store,
            &list.account_id,
            &list.id,
            &conflict.operation_id,
            &conflict.remote_etag,
            resolution,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id.clone(), view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not resolve due_date conflict: {error}"))
            }
        }
    }

    fn resolve_completion(&mut self, resolution: SummaryResolution) {
        if !self.allow_mutation() {
            return;
        }
        let Some(conflict) = self
            .selected_remote
            .as_ref()
            .and_then(|task| task.completion_conflict.clone())
        else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match tasks_sync::resolve_completion_conflict(
            store,
            &list.account_id,
            &list.id,
            &conflict.operation_id,
            &conflict.remote_etag,
            resolution,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                self.selected_remote = None;
                match (remote_view(store, &list.id), store.pending_count()) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id, view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Choice saved, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Choice saved, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not resolve completion conflict: {error}"))
            }
        }
    }

    fn retry_conflicted_creation(&mut self) {
        if !self.allow_mutation() {
            return;
        }
        let Some(task) = self.selected_task.clone() else {
            return;
        };
        let Some(list) = self
            .lists
            .iter()
            .find(|list| list.id == task.list_id)
            .cloned()
        else {
            return;
        };
        let Some(conflict) = self
            .remote_views
            .get(&list.id)
            .and_then(|view| view.creation_conflicts.get(&task.id))
            .cloned()
        else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.retry_creation_conflict_as_copy(
            &list.account_id,
            &conflict.operation_id,
            &conflict.remote_etag,
        ) {
            Ok(()) => {
                let generation = self.view_generation.entry(list.id.clone()).or_default();
                *generation = generation.wrapping_add(1);
                let view = remote_view(store, &list.id);
                let pending = store.pending_count();
                self.load_page(self.page);
                match (view, pending) {
                    (Ok(view), Ok(pending)) => {
                        self.remote_views.insert(list.id.clone(), view);
                        self.pending = pending;
                        self.error = None;
                    }
                    (Err(error), _) => {
                        self.error = Some(format!(
                            "Copy queued, but the view could not be refreshed: {error}"
                        ))
                    }
                    (_, Err(error)) => {
                        self.error = Some(format!(
                            "Copy queued, but pending status could not be refreshed: {error}"
                        ))
                    }
                }
                self.selected_task = self.tasks.iter().find(|item| item.id == task.id).cloned();
            }
            Err(error) => {
                self.error = Some(format!(
                    "Could not queue a separate copy: {error}. Later local changes or missing permission must be resolved first."
                ))
            }
        }
    }
    fn allow_mutation(&mut self) -> bool {
        if self.removing_account.is_some() {
            self.error = Some("Account removal is in progress.".into());
            false
        } else {
            true
        }
    }

    fn toggle_notification_setting(&mut self, privacy: bool) {
        if !self.allow_mutation() {
            return;
        }
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let result = store.notification_settings().and_then(|mut settings| {
            if privacy {
                settings.privacy_mode = !settings.privacy_mode;
            } else {
                settings.enabled = !settings.enabled;
            }
            store.set_notification_settings(settings)
        });
        self.error = result
            .err()
            .map(|error| format!("Could not save notification settings: {error}"));
        self.notification_status = None;
    }

    fn test_notification(&mut self, cx: &mut Context<Self>) {
        match self.store.as_ref().map(Store::notification_settings) {
            Some(Ok(settings)) if settings.enabled => {
                cx.show_system_notification(gpui::SystemNotification {
                    tag: "nextcloud-tasks-test".into(),
                    title: APP_TITLE.into(),
                    body: "This is a test notification.".into(),
                    actions: Vec::new(),
                });
                self.error = None;
                self.notification_status = Some(
                    "Test notification requested. Delivery depends on your system settings.".into(),
                );
            }
            Some(Ok(_)) => {
                self.notification_status = Some("Enable notifications to send a test.".into())
            }
            Some(Err(error)) => {
                self.error = Some(format!("Could not read notification settings: {error}"))
            }
            None => self.error = Some("Local database is unavailable".into()),
        }
    }
}

fn action_button(id: impl Into<gpui::ElementId>) -> Button {
    Button::new(id)
        .cursor_pointer()
        .justify_start()
        .flex_shrink_0()
        .px_2()
        .py_1()
        .line_height(gpui::relative(1.4))
        .rounded_md()
        .hover(|style| style.bg(gpui::rgba(0x629afa32)))
        .focus_visible(|style| style.bg(rgb(0x2357b7)).text_color(rgb(0xffffff)))
}

#[derive(Clone, Copy)]
enum ButtonStyle {
    Primary,
    Secondary,
    Danger,
}

fn page_button(id: impl Into<gpui::ElementId>, light: bool, kind: ButtonStyle) -> Button {
    let (fill, ink, border, hover, pressed) = match (kind, light) {
        (ButtonStyle::Primary, _) => (0x2357b7, 0xffffff, 0x2357b7, 0x194ba9, 0x143980),
        (ButtonStyle::Secondary, true) => (0xffffff, 0x1e3249, 0xc8d4e2, 0xeaf2fe, 0xd7e6fb),
        (ButtonStyle::Secondary, false) => (0x293547, 0xe7edf5, 0x435268, 0x354763, 0x40587b),
        (ButtonStyle::Danger, true) => (0xfff7f7, 0xa8212b, 0xefc2c6, 0xffe6e8, 0xffd5d9),
        (ButtonStyle::Danger, false) => (0x38252e, 0xffacb2, 0x79424e, 0x502e3a, 0x633541),
    };
    action_button(id)
        .justify_center()
        .items_center()
        .text_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .min_h(px(34.))
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(fill))
        .text_color(rgb(ink))
        .hover(move |b| b.bg(rgb(hover)))
        .active(move |b| b.bg(rgb(pressed)))
        .focus_visible(move |b| {
            b.border_color(rgb(palette(light, ACCENT)))
                .bg(rgb(hover))
                .underline()
        })
}

fn setting_switch(id: &'static str, label: &'static str, enabled: bool, light: bool) -> Button {
    action_button(id)
        .w_full()
        .justify_between()
        .items_center()
        .child(label)
        .child(
            div()
                .w(px(38.))
                .h(px(22.))
                .rounded_full()
                .flex()
                .items_center()
                .px(px(3.))
                .bg(rgb(if enabled {
                    0x3367cc
                } else {
                    palette(light, MUTED)
                }))
                .when(enabled, |d| d.justify_end())
                .child(div().size(px(16.)).rounded_full().bg(rgb(0xffffff))),
        )
}

fn task_row(light: bool, selected: bool, subtask: bool) -> gpui::Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded_lg()
        .px_1()
        .border_1()
        .border_color(rgb(if selected {
            palette(light, ACCENT)
        } else if light {
            0xdfe5ef
        } else {
            0x303d50
        }))
        .shadow_sm()
        .py_1()
        .pr_2()
        .when(subtask, |d| d.ml_6())
        .bg(rgb(if selected {
            if light { 0xdce9ff } else { 0x263e60 }
        } else {
            palette(light, SURFACE)
        }))
}

fn completion_button(id: String, done: bool, enabled: bool, light: bool) -> Button {
    let color = rgb(palette(light, if enabled { ACCENT } else { MUTED }));
    action_button(id)
        .disabled(!enabled)
        .w(px(42.))
        .h(px(44.))
        .justify_center()
        .items_center()
        .child(
            div()
                .size(px(19.))
                .rounded_full()
                .border_2()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .when(done, |d| {
                    d.bg(color)
                        .text_color(rgb(palette(light, SURFACE)))
                        .text_sm()
                        .child("✓")
                }),
        )
}

fn field_frame<T: Focusable + 'static>(
    input: &Entity<T>,
    light: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let handle = input.focus_handle(cx);
    let focus = handle.clone();
    div()
        .id(("field", input.entity_id()))
        .track_focus(&handle)
        .cursor_text()
        .w_full()
        .h(px(40.))
        .flex_shrink_0()
        .px_3()
        .py(px(6.))
        .rounded_md()
        .bg(rgb(palette(light, SURFACE)))
        .text_color(rgb(palette(light, FOREGROUND)))
        .border_2()
        .border_color(rgb(if light { 0xcbd5e1 } else { 0x475569 }))
        .focus(move |s| {
            s.border_color(rgb(palette(light, ACCENT)))
                .bg(rgb(if light { 0xf5f9ff } else { 0x1b3049 }))
        })
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            focus.focus(window, cx)
        })
}

fn editor_colors(light: bool) -> gpui_base::input::InputEditorStyle {
    gpui_base::input::InputEditorStyle {
        foreground: rgb(palette(light, FOREGROUND)).into(),
        muted_foreground: rgb(palette(light, MUTED)).into(),
        background: rgb(palette(light, SURFACE)).into(),
        caret: rgb(if light { 0x064fb4 } else { 0xffffff }).into(),
        selection: gpui::rgba(if light { 0x488cef55 } else { 0x4098fa77 }).into(),
        ..Default::default()
    }
}

fn description_field(
    input: &Entity<TextareaState>,
    light: bool,
    cx: &mut App,
) -> impl IntoElement + use<> {
    input.update(cx, |state, _| state.set_editor_style(editor_colors(light)));
    field_frame(input, light, cx)
        .h(px(140.))
        .child(Textarea::new(input))
}

fn text_field(input: &Entity<InputState>, light: bool, cx: &mut App) -> impl IntoElement + use<> {
    input.update(cx, |state, _| state.set_editor_style(editor_colors(light)));
    field_frame(input, light, cx).child(Input::new(input))
}

impl Prototype {
    fn navigation(
        &self,
        id: &'static str,
        label: &'static str,
        screen: Screen,
        light: bool,
        cx: &Context<Self>,
    ) -> Button {
        let count = match id {
            "tasks-page" => self.badges.total(Collection::All),
            "connection-page" => Some(self.accounts.len()),
            _ => None,
        };
        action_button(id)
            .w_full()
            .px_3()
            .py_2()
            .when(self.screen == screen && self.collection.is_none(), |b| {
                b.bg(rgb(if light { 0xdce9ff } else { 0x263e60 }))
                    .text_color(rgb(palette(light, ACCENT)))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .child(label)
            .when_some(count, |b, n| {
                b.items_center().justify_between().child(collections::badge(
                    n,
                    self.screen == screen && self.collection.is_none(),
                    light,
                ))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.collection.take().is_some() {
                    this.search_results = None;
                    this.search_generation += 1;
                    this.search_loading = false;
                }
                this.screen = screen;
                if screen == Screen::Settings {
                    this.startup.refresh();
                }
                if screen == Screen::Connection
                    && (this.accounts.is_empty() || this.adding_account)
                    && let Some(input) = &this.server_input
                {
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
                cx.notify();
            }))
    }
}

impl Render for Prototype {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_badges(cx);
        let light = light_theme(self.database_path.as_deref());
        let status = self.error.clone().unwrap_or_else(|| {
            if self.pending == 0 {
                String::new()
            } else if self.pending == 1 {
                "1 pending change".to_owned()
            } else {
                format!("{} pending changes", self.pending)
            }
        });
        let mut sidebar = div()
            .id("lists")
            .w(px(236.))
            .flex_shrink_0()
            .h_full()
            .bg(rgb(palette(light, SIDEBAR)))
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .overflow_y_scroll()
            .child(self.navigation("tasks-page", "Tasks", Screen::Tasks, light, cx))
            .child(self.navigation(
                "connection-page",
                "Connection",
                Screen::Connection,
                light,
                cx,
            ))
            .child(self.navigation("settings-page", "Settings", Screen::Settings, light, cx))
            .when(!self.lists.is_empty(), |d| {
                d.child(self.collection_menu(light, cx))
            })
            .child(
                div()
                    .mt_4()
                    .mb_1()
                    .px_3()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette(light, MUTED)))
                    .child("MY LISTS"),
            );
        let card = || {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap_2()
                .p_5()
                .rounded_lg()
                .bg(rgb(palette(light, SURFACE)))
        };
        let heading = |label: &'static str| {
            div()
                .text_lg()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(label)
        };
        let mut settings_page = card().child(heading("Appearance")).child(
            setting_switch("toggle-theme", "Dark theme", !light, light).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(path) = this.database_path.as_deref() {
                        this.error = set_light_theme(path, !light)
                            .err()
                            .map(|error| format!("Could not save theme: {error}"));
                    } else {
                        this.error = Some("Local database is unavailable".into());
                    }
                    cx.notify();
                },
            )),
        );
        #[cfg(windows)]
        if self.screen == Screen::Settings {
            settings_page = settings_page.child(
                div()
                    .mt_3()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child("System tray"),
            );
            for (id, label, key) in [
                (
                    "tray-minimize",
                    "Minimize to tray",
                    tray::OptionKey::Minimize,
                ),
                ("tray-close", "Close to tray", tray::OptionKey::Close),
                (
                    "tray-startup",
                    "Start minimized to tray",
                    tray::OptionKey::Startup,
                ),
            ] {
                settings_page = settings_page.child(
                    setting_switch(id, label, key.enabled(self.database_path.as_deref()), light)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.error = key
                                .toggle(this.database_path.as_deref())
                                .err()
                                .map(|e| format!("Could not save tray setting: {e}"));
                            cx.notify();
                        })),
                );
            }
            settings_page = settings_page.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child("Sync and reminders stay active. Right-click the icon to quit."),
            );
        }
        #[cfg(windows)]
        if self.screen == Screen::Settings
            && self
                .database_path
                .as_deref()
                .and_then(std::path::Path::parent)
                == runtime::default_dir().as_deref()
        {
            let key = tray::OptionKey::KeepSettings;
            settings_page = settings_page.child(
                setting_switch("keep-settings", "Keep settings after uninstall", key.enabled(self.database_path.as_deref()), light)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.error = key.toggle(this.database_path.as_deref()).err().map(|e| format!("Could not save uninstall preference: {e}"));
                        cx.notify();
                    })),
            ).child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Turn off to reset theme, tray, navigation, instance and sync interval settings on uninstall. Tasks and reminders are always kept."));
        }
        if let Some(Ok(settings)) = self.store.as_ref().map(Store::notification_settings) {
            settings_page = settings_page
                .child(
                    div()
                        .mt_3()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child("Notifications"),
                )
                .child(
                    setting_switch(
                        "toggle-notifications",
                        "Show notifications",
                        settings.enabled,
                        light,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_notification_setting(false);
                        cx.notify();
                    })),
                )
                .child(
                    setting_switch(
                        "toggle-notification-privacy",
                        "Hide task details",
                        settings.privacy_mode,
                        light,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_notification_setting(true);
                        cx.notify();
                    })),
                )
                .child(
                    page_button("test-notification", light, ButtonStyle::Secondary)
                        .child("Send test notification")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.test_notification(cx);
                            cx.notify();
                        })),
                );
            if let Some(status) = &self.notification_status {
                settings_page = settings_page.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(status.clone()),
                );
            }
        }
        if self.screen == Screen::Settings {
            settings_page = settings_page.child(self.navigation_settings(light, cx));
        }
        let busy =
            self.login_in_progress || self.discovery_in_progress || self.removing_account.is_some();
        let show_form = self.accounts.is_empty() || self.adding_account;
        let mut connections = div().flex().flex_col().gap_4();
        if !show_form {
            connections = connections.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading("Your accounts"))
                    .child(
                        page_button("add-account", light, ButtonStyle::Primary)
                            .disabled(busy)
                            .when(busy, |b| b.opacity(0.55))
                            .child("＋  Add account")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.adding_account = true;
                                this.error = None;
                                this.login_status = None;
                                if let Some(input) = &this.server_input {
                                    input.update(cx, |state, cx| {
                                        state.set_value("", window, cx);
                                        state.focus(window, cx);
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        let mut connection = card().child(heading("Connect to Nextcloud"));
        if self.accounts.is_empty() {
            connection = connection.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child("Enter your server address to sign in and sync your lists."),
            );
        }
        if show_form && let Some(input) = &self.server_input {
            connection = connection
                .child(
                    div()
                        .mt_3()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child("Nextcloud server URL"),
                )
                .child(text_field(input, light, cx));
            if self.manual_inputs.is_none() {
                connection = connection.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            page_button("connect-account", light, ButtonStyle::Primary)
                                .disabled(busy)
                                .when(busy, |b| b.opacity(0.55))
                                .child(if self.login_in_progress {
                                    "Connecting…"
                                } else {
                                    "Sign in with browser"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(input) = &this.server_input {
                                        let url = input.read(cx).value().to_string();
                                        this.start_login(LoginRequest::Add(url), cx);
                                    }
                                })),
                        )
                        .child(
                            page_button("show-manual-login", light, ButtonStyle::Secondary)
                                .disabled(busy)
                                .when(busy, |b| b.opacity(0.55))
                                .child("Use app password")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if !this.login_in_progress && this.removing_account.is_none() {
                                        let username = cx.new(|cx| {
                                            InputState::new(window, cx).placeholder("Username")
                                        });
                                        username.update(cx, |state, cx| state.focus(window, cx));
                                        this.manual_inputs = Some((
                                            username,
                                            cx.new(|cx| {
                                                InputState::new(window, cx)
                                                    .placeholder("App password")
                                                    .masked(true)
                                            }),
                                        ));
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
            if let Some((username, password)) = &self.manual_inputs {
                connection = connection
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child("Use an app password from Nextcloud’s security settings."),
                    )
                    .child(text_field(username, light, cx))
                    .child(text_field(password, light, cx))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                page_button("manual-login", light, ButtonStyle::Primary)
                                    .disabled(busy)
                                    .when(busy, |b| b.opacity(0.55))
                                    .child("Connect")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.login_in_progress || this.removing_account.is_some()
                                        {
                                            return;
                                        }
                                        if let (Some(server), Some((username, password))) =
                                            (&this.server_input, this.manual_inputs.take())
                                        {
                                            let url = server.read(cx).value().to_string();
                                            let username = username.read(cx).value().to_string();
                                            let password = Zeroizing::new(
                                                password.read(cx).value().to_string(),
                                            );
                                            this.start_login(
                                                LoginRequest::Manual(url, username, password),
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                page_button("cancel-manual-login", light, ButtonStyle::Secondary)
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.manual_inputs = None;
                                        this.adding_account = false;
                                        cx.notify();
                                    })),
                            ),
                    );
            }
            if !self.accounts.is_empty() && self.manual_inputs.is_none() && !busy {
                connection = connection.child(
                    div().flex().child(
                        page_button("close-add-account", light, ButtonStyle::Secondary)
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adding_account = false;
                                this.error = None;
                                cx.notify();
                            })),
                    ),
                );
            }
            connections = connections.child(connection);
        }
        if let Some(status) = &self.login_status {
            connections = connections.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child(status.clone()),
            );
        }
        for account in &self.accounts {
            let discovery_account = account.clone();
            let reauth_account = account.clone();
            let remove_account = account.clone();
            let retain_account = account.clone();
            let remove_id = account.id.clone();
            sidebar = sidebar.child(
                div()
                    .mt_4()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child(account.username.clone()),
            );
            if let Some((id, input)) = &self.list_input {
                if id == &account.id {
                    let account_id = account.id.clone();
                    sidebar = sidebar
                        .child(text_field(input, light, cx))
                        .child(
                            page_button(
                                format!("save-list-{}", account.id),
                                light,
                                ButtonStyle::Primary,
                            )
                            .child("Create list")
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some((_, input)) = &this.list_input {
                                        let title = input.read(cx).value().to_string();
                                        if this.create_local_list(&account_id, &title) {
                                            this.list_input = None;
                                            this.scheduler_tick(cx);
                                        }
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            page_button(
                                format!("cancel-list-{}", account.id),
                                light,
                                ButtonStyle::Secondary,
                            )
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.list_input = None;
                                cx.notify();
                            })),
                        );
                }
            } else {
                let account_id = account.id.clone();
                sidebar = sidebar.child(
                    action_button(format!("add-list-{}", account.id))
                        .text_sm()
                        .text_color(rgb(palette(light, ACCENT)))
                        .child("＋  New list")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.allow_mutation() {
                                let input = cx
                                    .new(|cx| InputState::new(window, cx).placeholder("List name"));
                                input.update(cx, |state, cx| state.focus(window, cx));
                                this.list_input = Some((account_id.clone(), input));
                            }
                            cx.notify();
                        })),
                );
            }
            let mut connection = card()
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(account.username.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(account.server_url.clone()),
                );
            if let Ok(server) = ServerUrl::parse(&account.server_url, false) {
                let url = format!("{}index.php/apps/tasks/", server.as_str());
                connection = connection.child(
                    page_button(
                        format!("web-tasks-{}", account.id),
                        light,
                        ButtonStyle::Secondary,
                    )
                    .child("Open Tasks in browser ↗")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            }
            if self.removal_confirmation.as_deref() == Some(account.id.as_str()) {
                connection = connection.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Sign out and keep offline tasks for your next sign-in. Deleting the local sync also clears this account’s cache. Unsynced work prevents deletion."))
                    .child(page_button(format!("sign-out-{}", account.id),light,ButtonStyle::Primary).child("Sign out and keep tasks").on_click(cx.listener(move |this, _, _, cx| this.remove_account(retain_account.clone(), false, cx))))
                    .child(page_button(format!("confirm-remove-{}", account.id),light,ButtonStyle::Danger).child(if self.removing_account.is_some() { "Removing…" } else { "Sign out and delete local sync" }).on_click(cx.listener(move |this, _, _, cx| this.remove_account(remove_account.clone(), true, cx))))
                    .child(page_button(format!("cancel-remove-{}", account.id),light,ButtonStyle::Secondary).child("Cancel").on_click(cx.listener(|this, _, _, cx| { if this.removing_account.is_none() { this.removal_confirmation = None; this.reminder_clear_confirmation = None; } cx.notify(); })));
                if let Some((id, snapshot)) = &self.reminder_clear_confirmation {
                    if id == &account.id {
                        let count = snapshot.len();
                        connection = connection.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(format!("Discard {count} device-local reminder(s) for this account? This cannot be undone. Tasks and server data are not deleted.")))
                            .child(page_button(format!("confirm-clear-reminders-{}", account.id),light,ButtonStyle::Danger).child("Discard local reminders").on_click(cx.listener(|this, _, _, cx| {
                                if this.allow_mutation() && this.can_change_selection()
                                    && let Some((id, snapshot)) = this.reminder_clear_confirmation.take()
                                    && let Some(store) = this.store.as_mut() {
                                    match store.clear_account_local_reminders(&id, &snapshot) {
                                        Ok(()) => { this.error = None; this.load_page(this.page); }
                                        Err(error) => this.error = Some(format!("Could not discard reminders; review them again: {error}")),
                                    }
                                }
                                cx.notify();
                            })))
                            .child(page_button(format!("cancel-clear-reminders-{}", account.id),light,ButtonStyle::Secondary).child("Keep reminders").on_click(cx.listener(|this, _, _, cx| { this.reminder_clear_confirmation = None; cx.notify(); })));
                    }
                } else {
                    let account_id = account.id.clone();
                    connection = connection.child(
                        page_button(
                            format!("clear-reminders-{}", account.id),
                            light,
                            ButtonStyle::Danger,
                        )
                        .child("Discard this account's local reminders…")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.allow_mutation()
                                && this.can_change_selection()
                                && let Some(store) = this.store.as_ref()
                            {
                                match store.account_local_reminders(&account_id) {
                                    Ok(snapshot) if snapshot.is_empty() => {
                                        this.error = Some(
                                            "This account has no device-local reminders.".into(),
                                        )
                                    }
                                    Ok(snapshot) => {
                                        this.error = None;
                                        this.reminder_clear_confirmation =
                                            Some((account_id.clone(), snapshot));
                                    }
                                    Err(error) => {
                                        this.error = Some(format!(
                                            "Could not inspect local reminders: {error}"
                                        ))
                                    }
                                }
                            }
                            cx.notify();
                        })),
                    );
                }
            } else {
                connection = connection.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            page_button(
                                format!("reauth-{}", account.id),
                                light,
                                ButtonStyle::Primary,
                            )
                            .disabled(busy)
                            .when(busy, |b| b.opacity(0.55))
                            .child("Sign in again")
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.start_login(
                                        LoginRequest::Reauthenticate(reauth_account.clone()),
                                        cx,
                                    )
                                },
                            )),
                        )
                        .child(
                            page_button(
                                format!("discover-{}", account.id),
                                light,
                                ButtonStyle::Secondary,
                            )
                            .disabled(busy || !self.sync_loading.is_empty())
                            .when(busy || !self.sync_loading.is_empty(), |b| b.opacity(0.55))
                            .child(if self.discovery_in_progress {
                                "Finding lists…"
                            } else {
                                "Find task lists"
                            })
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.start_discovery(discovery_account.clone(), cx)
                                },
                            )),
                        )
                        .child(
                            page_button(
                                format!("remove-{}", account.id),
                                light,
                                ButtonStyle::Danger,
                            )
                            .disabled(busy)
                            .when(busy, |b| b.opacity(0.55))
                            .child("Sign out…")
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.removing_account.is_none() {
                                        this.removal_confirmation = Some(remove_id.clone());
                                        this.reminder_clear_confirmation = None;
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
            connections = connections.child(connection);
            for list in self
                .lists
                .iter()
                .filter(|list| list.account_id == account.id)
            {
                let id = list.id.clone();
                let selected_list = list.clone();
                let selected = self.selected_list.as_deref() == Some(id.as_str());
                let drop_list = list.clone();
                sidebar = sidebar.child(
                    div()
                        .drag_over::<drag::Drag>(|s, _, _, _| s.bg(rgb(0x314873)))
                        .on_drop(cx.listener(move |this, item: &drag::Drag, _, cx| {
                            this.move_to(item, &drop_list, cx);
                            cx.notify()
                        }))
                        .child(
                            action_button(format!("list-{id}"))
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(rgb(palette(
                                    light,
                                    if selected
                                        && self.screen == Screen::Tasks
                                        && self.collection.is_none()
                                    {
                                        SURFACE
                                    } else {
                                        SIDEBAR
                                    },
                                )))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().truncate().child(list.title.clone()))
                                        .when(list.local_only, |element| {
                                            element.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(palette(light, MUTED)))
                                                    .child(
                                                        self.sync_status
                                                            .get(&list.id)
                                                            .cloned()
                                                            .unwrap_or_else(|| {
                                                                "Waiting to sync".into()
                                                            }),
                                                    ),
                                            )
                                        }),
                                )
                                .w_full()
                                .items_center()
                                .gap_1()
                                .when_some(self.badges.list(&id), |b, n| {
                                    b.child(collections::badge(
                                        n,
                                        selected
                                            && self.screen == Screen::Tasks
                                            && self.collection.is_none(),
                                        light,
                                    ))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.can_change_selection() {
                                        cx.notify();
                                        return;
                                    }
                                    this.screen = Screen::Tasks;
                                    this.filter = TaskFilter::All;
                                    this.collection = None;
                                    this.search_results = None;
                                    this.search_generation += 1;
                                    this.search_loading = false;
                                    this.selected_list = Some(id.clone());
                                    this.load_page(0);
                                    this.selected_remote = None;
                                    this.load_remote(selected_list.clone(), cx);
                                    cx.notify();
                                })),
                        ),
                );
                if list.local_only {
                    let unknown = self
                        .store
                        .as_ref()
                        .and_then(|store| store.pending_mutations(&account.id).ok())
                        .and_then(|items| {
                            items.into_iter().find(|item| {
                                item.entity_id == list.id
                                    && item.kind == "create_list"
                                    && item.state == "unknown"
                            })
                        });
                    if let Some(review) = self
                        .list_review
                        .as_ref()
                        .filter(|review| review.list.id == list.id)
                    {
                        let review = review.clone();
                        if let Some(observed) = review.observed.clone() {
                            let name = observed
                                .display_name
                                .clone()
                                .unwrap_or_else(|| "Unnamed list".into());
                            sidebar = sidebar
                            .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(format!("Server list: {name}\n{}", observed.url)))
                            .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("The server response was lost. This list may already have existed. Connect your local tasks to this server list only if you recognize it."))
                            .child(page_button(format!("confirm-list-review-{}", list.id),light,ButtonStyle::Secondary).child("Connect to this list").on_click(cx.listener(move |this, _, _, cx| this.review_list_creation(review.list.clone(), review.operation.clone(), Some(observed.clone()), false, cx))));
                        } else {
                            sidebar = sidebar
                                .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("The list was not shown by the server. You can retry creation at the same address; the server must reject it if a list already exists there."))
                                .child(page_button(format!("retry-list-review-{}", list.id),light,ButtonStyle::Secondary).child("Retry list creation").on_click(cx.listener(move |this, _, _, cx| this.review_list_creation(review.list.clone(), review.operation.clone(), None, true, cx))));
                        }
                        sidebar = sidebar.child(
                            page_button(
                                format!("cancel-list-review-{}", list.id),
                                light,
                                ButtonStyle::Secondary,
                            )
                            .child("Cancel review")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.list_review = None;
                                cx.notify();
                            })),
                        );
                    } else if let Some(operation) = unknown.filter(|_| self.list_review.is_none()) {
                        let selected = list.clone();
                        sidebar = sidebar.child(
                            page_button(
                                format!("review-list-{}", list.id),
                                light,
                                ButtonStyle::Secondary,
                            )
                            .child("Review server list…")
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.review_list_creation(
                                        selected.clone(),
                                        operation.id.clone(),
                                        None,
                                        false,
                                        cx,
                                    )
                                },
                            )),
                        );
                    }
                }
                if selected && !list.local_only {
                    if let Some(view) = self.sharing.as_ref().filter(|v| v.list.id == list.id) {
                        if let Some(message) = &view.message {
                            sidebar = sidebar.child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette(light, MUTED)))
                                    .child(message.clone()),
                            );
                        }
                        if let Some(shares) = &view.shares {
                            if shares.is_empty() {
                                sidebar = sidebar.child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(palette(light, MUTED)))
                                        .child("No shares"),
                                );
                            }
                            for (index, share) in shares.iter().enumerate() {
                                let href = share.href.clone();
                                let remove_href = href.clone();
                                let writable = share.writable;
                                let label = share.display_name.as_deref().unwrap_or(&share.href);
                                sidebar = sidebar
                                    .child(div().text_sm().child(format!(
                                        "{} ({})",
                                        label,
                                        if writable { "can edit" } else { "read only" }
                                    )))
                                    .child(
                                        page_button(
                                            format!("share-access-{}-{index}", list.id),
                                            light,
                                            ButtonStyle::Secondary,
                                        )
                                        .child(if writable {
                                            "Make read only"
                                        } else {
                                            "Allow editing"
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.refresh_sharing(
                                                    Some((href.clone(), Some(!writable))),
                                                    cx,
                                                )
                                            }),
                                        ),
                                    )
                                    .child(
                                        page_button(
                                            format!("share-remove-{}-{index}", list.id),
                                            light,
                                            ButtonStyle::Danger,
                                        )
                                        .child("Remove share")
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.refresh_sharing(
                                                    Some((remove_href.clone(), None)),
                                                    cx,
                                                )
                                            }),
                                        ),
                                    );
                            }
                            sidebar = sidebar.child(text_field(&view.input, light, cx));
                            for (kind, write, label) in [
                                ("users", false, "Share with user (read only)"),
                                ("users", true, "Share with user (can edit)"),
                                ("groups", false, "Share with group (read only)"),
                                ("groups", true, "Share with group (can edit)"),
                            ] {
                                sidebar = sidebar.child(page_button(format!("share-add-{}-{kind}-{write}", list.id),light,ButtonStyle::Primary).child(label).on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(view) = this.sharing.as_mut() else { return };
                                    let name = view.input.read(cx).value().trim().to_string();
                                    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'@')) {
                                        view.message = Some("Enter a local user or group ID using letters, numbers, '.', '_', '-' or '@'.".into()); cx.notify(); return;
                                    }
                                    this.refresh_sharing(Some((format!("principal:principals/{kind}/{name}"), Some(write))), cx);
                                })));
                            }
                        }
                        if !view.busy {
                            sidebar = sidebar
                                .child(
                                    page_button(
                                        format!("sharing-refresh-{}", list.id),
                                        light,
                                        ButtonStyle::Secondary,
                                    )
                                    .child("Refresh shares")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.refresh_sharing(None, cx)
                                        }),
                                    ),
                                )
                                .child(
                                    page_button(
                                        format!("sharing-close-{}", list.id),
                                        light,
                                        ButtonStyle::Secondary,
                                    )
                                    .child("Close sharing")
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.sharing = None;
                                            cx.notify();
                                        },
                                    )),
                                );
                        }
                    } else if self.sharing.is_none() {
                        let list = list.clone();
                        sidebar = sidebar.child(
                            action_button(format!("sharing-open-{}", list.id))
                                .text_sm()
                                .text_color(rgb(palette(light, ACCENT)))
                                .child("Manage sharing…")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let input = cx.new(|cx| {
                                        InputState::new(window, cx)
                                            .placeholder("Nextcloud user or group ID")
                                    });
                                    input.update(cx, |state, cx| state.focus(window, cx));
                                    this.sharing = Some(SharingState {
                                        list: list.clone(),
                                        input,
                                        shares: None,
                                        busy: false,
                                        message: None,
                                    });
                                    this.refresh_sharing(None, cx);
                                })),
                        );
                    }
                }
            }
        }
        let title = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .map(|list| list.title.clone())
            .unwrap_or_else(|| "Your tasks".to_owned());
        let can_create = self.lists.iter().any(|list| {
            Some(list.id.as_str()) == self.selected_list.as_deref()
                && (list.local_only || list.can_create == Some(true))
        });
        #[cfg(windows)]
        tray::update_menu(
            light,
            can_create
                && !self
                    .bulk
                    .as_ref()
                    .is_some_and(|(id, _)| Some(id) == self.selected_list.as_ref()),
        );
        let selected_list = self
            .lists
            .iter()
            .find(|list| Some(list.id.as_str()) == self.selected_list.as_deref())
            .cloned();
        let is_remote = selected_list.as_ref().is_some_and(|list| !list.local_only);
        self.prepare_subtask(can_create, window, cx);
        let reminder_requests = match (&self.store, &selected_list) {
            (Some(store), Some(list)) if !list.local_only => store.server_reminder_drafts(&list.id),
            _ => Ok(Vec::new()),
        };
        let remote_view = self
            .selected_list
            .as_ref()
            .and_then(|id| self.remote_views.get(id));
        let remote_has_next = remote_view.is_some_and(|view| {
            view.indices(self.filter).len() as u64
                > self.page.saturating_add(1).saturating_mul(PAGE_SIZE)
        });
        let mut rows = div()
            .id(format!("task-rows-{:?}", self.filter))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        if self.selected_list.is_none() {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .self_center()
                    .mt_8()
                    .gap_3()
                    .child(heading(if self.accounts.is_empty() {
                        "Welcome to NextTasks"
                    } else {
                        "No lists yet"
                    }))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(if self.accounts.is_empty() {
                                "Connect your account to start making lists."
                            } else {
                                "Create a list or find your existing lists."
                            }),
                    )
                    .child(
                        self.navigation(
                            "empty-connect",
                            "Open connection  →",
                            Screen::Connection,
                            light,
                            cx,
                        )
                        .text_color(rgb(palette(light, ACCENT))),
                    ),
            );
        } else if is_remote {
            if let Some(view) = remote_view {
                let indices = view.indices(self.filter);
                if indices.is_empty() && self.tasks.is_empty() {
                    rows = rows.child(div().text_color(rgb(palette(light, MUTED))).child(
                        if self.filter == TaskFilter::All {
                            "No tasks in the cache yet."
                        } else {
                            filters::empty_message(self.filter)
                        },
                    ));
                }
                let mut page: Vec<_> = indices
                    .iter()
                    .skip((self.page * PAGE_SIZE) as usize)
                    .take(PAGE_SIZE as usize)
                    .copied()
                    .collect();
                self.sorting.remote(&mut page, view);
                for index in cards::grouped(&page, |child, parent| {
                    let parent = &view.tasks[parent];
                    !parent.unavailable
                        && parent.todo.recurrence_id.is_none()
                        && view.tasks[child]
                            .todo
                            .parent_uids
                            .contains(&parent.todo.uid)
                }) {
                    let task = view.tasks[index].clone();
                    let status = cards::cloud_state(
                        &task,
                        view,
                        reminder_requests.as_ref().ok().map(|requests| {
                            requests
                                .iter()
                                .any(|r| r.remote_url == task.url && r.uid == task.todo.uid)
                        }),
                        self.remote_loading
                            .contains(self.selected_list.as_deref().unwrap_or_default()),
                    );
                    let done = task.todo.status.as_deref() == Some("COMPLETED");
                    let enabled = !task.unavailable
                        && task.completion_conflict.is_none()
                        && task.deletion_id.is_none()
                        && task.completion_allowed
                        && selected_list
                            .as_ref()
                            .is_some_and(|list| list.writable == Some(true));
                    let current = self
                        .selected_remote
                        .as_ref()
                        .is_some_and(|t| t.url == task.url);
                    let toggle = task.clone();
                    rows = rows.child(
                        drag::card(
                            task_row(light, current, !task.todo.parent_uids.is_empty()),
                            self.selected_list.as_ref(),
                            properties::Target::remote(&task),
                            task.todo.uid.clone(),
                            task.todo.summary.as_deref().unwrap_or("Task"),
                            cx,
                        )
                        .child(
                            completion_button(format!("done-remote-{index}"), done, enabled, light)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if enabled && this.can_change_selection() {
                                        this.selected_remote = Some(toggle.clone());
                                        this.selected_task = None;
                                        this.toggle_remote_completion(cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            cards::remote(
                                &task,
                                status,
                                view,
                                self,
                                format!("remote-task-{index}"),
                                light,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if !this.can_change_selection() {
                                        cx.notify();
                                        return;
                                    }
                                    this.selected_task = None;
                                    this.selected_remote = Some(task.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                    );
                }
            } else {
                rows = rows.child(
                    div()
                        .text_color(rgb(palette(light, MUTED)))
                        .child("Select Refresh tasks to load this list."),
                );
            }
        } else if self.tasks.is_empty() {
            rows = rows.child(div().text_color(rgb(palette(light, MUTED))).child(
                if self.filter != TaskFilter::All || can_create {
                    filters::empty_message(self.filter)
                } else {
                    "Remote tasks have not been loaded yet."
                },
            ));
        }
        let mut page: Vec<_> = self.tasks.iter().collect();
        self.sorting.local(&mut page);
        for task in cards::grouped(&page, |child, parent| {
            child.parent_id.as_ref() == Some(&parent.id)
        }) {
            let task = task.clone();
            let data = self
                .store
                .as_ref()
                .and_then(|store| store.task_details(&task.id).ok())
                .unwrap_or_default();
            let creation_conflict =
                remote_view.is_some_and(|view| view.creation_conflicts.contains_key(&task.id));
            let status = cards::local_state(is_remote, creation_conflict);
            let toggle = task.clone();
            let current = self.selected_task.as_ref().is_some_and(|t| t.id == task.id);
            rows = rows.child(
                drag::card(
                    task_row(
                        light,
                        current,
                        task.parent_id.is_some() || task.parent_remote_url.is_some(),
                    ),
                    self.selected_list.as_ref(),
                    self.store
                        .as_ref()
                        .and_then(|store| properties::Target::local(store, &task)),
                    task.id.clone(),
                    &task.title,
                    cx,
                )
                .child(
                    completion_button(
                        format!("done-{}", task.id),
                        task.completed,
                        !creation_conflict,
                        light,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !creation_conflict && this.can_change_selection() {
                            this.selected_task = Some(toggle.clone());
                            this.selected_remote = None;
                            this.toggle_selected_completion();
                            if !current {
                                this.selected_task = None;
                            }
                        }
                        cx.notify();
                    })),
                )
                .child(
                    cards::local(
                        &task,
                        &data,
                        status,
                        self.status_name(task.workflow_status),
                        light,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.can_change_selection() {
                            cx.notify();
                            return;
                        }
                        this.selected_task = Some(task.clone());
                        this.selected_remote = None;
                        cx.notify();
                    })),
                ),
            );
        }
        let mut pager = div().flex().gap_3().text_sm();
        if self.page > 0 {
            pager = pager.child(
                page_button("previous", light, ButtonStyle::Secondary)
                    .child("Previous")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.can_change_selection() {
                            cx.notify();
                            return;
                        }
                        this.load_page(this.page - 1);
                        this.selected_remote = None;
                        cx.notify();
                    })),
            );
        }
        if if is_remote {
            remote_has_next || self.has_next
        } else {
            self.has_next
        } {
            pager = pager.child(
                page_button("next", light, ButtonStyle::Secondary)
                    .child("Next")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.can_change_selection() {
                            cx.notify();
                            return;
                        }
                        this.load_page(this.page + 1);
                        this.selected_remote = None;
                        cx.notify();
                    })),
            );
        }
        let details = self
            .selected_remote
            .as_ref()
            .map(|task| {
                let mut details = remote_task_details(&task.todo);
                if let (Some(store), Some(list_id)) = (&self.store, &self.selected_list)
                    && let Some(recurrence) = cached_recurrence_details(
                        store,
                        list_id,
                        task,
                        chrono::Local::now().date_naive(),
                    )
                {
                    details.push('\n');
                    details.push_str(&recurrence);
                }
                details
            })
            .or_else(|| {
                self.selected_task.as_ref().map(|task| {
                    format!(
                        "{}\nPriority: {}\nDue: {}\nDescription: {}\nLocal reminder: {}",
                        task.title,
                        task.priority,
                        task.due_date.as_deref().unwrap_or("Not set"),
                        if task.description.is_empty() {
                            "Not set"
                        } else {
                            &task.description
                        },
                        task.local_reminder_at
                            .and_then(format_reminder_time)
                            .unwrap_or_else(|| "Not set".into())
                    )
                })
            })
            .unwrap_or_else(|| "Select a task to see its details.".to_owned());
        let origin = if let (Some(task), Some(view)) = (&self.selected_remote, remote_view) {
            cards::cloud_state(
                task,
                view,
                reminder_requests.as_ref().ok().map(|requests| {
                    requests
                        .iter()
                        .any(|r| r.remote_url == task.url && r.uid == task.todo.uid)
                }),
                self.remote_loading
                    .contains(self.selected_list.as_deref().unwrap_or_default()),
            )
        } else {
            cards::local_state(
                is_remote,
                self.selected_task.as_ref().is_some_and(|t| {
                    remote_view.is_some_and(|v| v.creation_conflicts.contains_key(&t.id))
                }),
            )
        };
        let (detail_title, detail_body) = details.split_once('\n').unwrap_or((&details, ""));
        let mut details_panel = div()
            .id("task-details")
            .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                if event.button == gpui::MouseButton::Left
                    && !this
                        .subtask_input
                        .as_ref()
                        .is_some_and(|(_, input)| !input.read(cx).value().trim().is_empty())
                {
                    this.dismiss_task_details(cx);
                }
            }))
            .w(px(300.))
            .when(window.viewport_size().width < px(760.), |d| d.flex_1())
            .flex_shrink_0()
            .h_full()
            .bg(rgb(palette(light, SIDEBAR)))
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading("Task details"))
                    .child(
                        action_button("close-details")
                            .child("Close")
                            .text_sm()
                            .on_click(cx.listener(|this, _, _, cx| this.dismiss_task_details(cx))),
                    ),
            )
            .child(
                div()
                    .rounded_lg()
                    .bg(rgb(palette(light, SURFACE)))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(detail_title.to_owned()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(detail_body.to_owned()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(palette(light, ACCENT)))
                            .child(origin),
                    ),
            );
        if !self.editing_remote
            && !self.editing_due
            && !self.editing_description
            && !self.editing_reminder
            && let Some((_, input)) = &self.subtask_input
        {
            details_panel = details_panel.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Subtasks"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(text_field(input, light, cx)))
                            .child(
                                page_button("add-subtask", light, ButtonStyle::Primary)
                                    .child("Add")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_subtask(window, cx)
                                    })),
                            ),
                    ),
            );
        }
        if let (Some(store), Some(list)) = (&self.store, &selected_list) {
            match task_relatives(
                store,
                &list.id,
                self.selected_task.as_ref(),
                self.selected_remote.as_ref(),
                remote_view,
            ) {
                Ok(links) => {
                    for (index, link) in links.into_iter().enumerate() {
                        details_panel = details_panel.child(
                            action_button(format!("related-{index}"))
                                .text_sm()
                                .text_color(rgb(palette(light, ACCENT)))
                                .child(link.label.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_search_hit(link.clone());
                                    cx.notify();
                                })),
                        );
                    }
                }
                Err(_) => details_panel = details_panel.child("Could not load related tasks."),
            }
        }
        if self.selected_task.is_some() || self.selected_remote.is_some() {
            details_panel = details_panel.child(self.properties(light, cx));
        }
        if let Some(task) = &self.selected_remote {
            let editable = task.deletion_id.is_none()
                && task.conflict.is_none()
                && !task.unavailable
                && task.todo.recurrence_id.is_none()
                && selected_list
                    .as_ref()
                    .is_some_and(|list| list.writable == Some(true));
            if self.editing_remote {
                if let Some(input) = &self.remote_input {
                    details_panel = details_panel
                        .child(text_field(input, light, cx))
                        .child(
                            page_button("save-remote-summary", light, ButtonStyle::Primary)
                                .child("Save local edit")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(input) = &this.remote_input {
                                        let value = input.read(cx).value().to_string();
                                        this.save_remote_summary(&value);
                                        this.schedule_upload(cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            page_button("cancel-remote-summary", light, ButtonStyle::Secondary)
                                .child("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing_remote = false;
                                    this.error = None;
                                    cx.notify();
                                })),
                        );
                }
            } else if let Some(conflict) = &task.conflict {
                let server_title = tasks_ical::parse_resource(&conflict.remote_body)
                    .ok()
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .and_then(|task| task.summary)
                    .unwrap_or_else(|| "Unavailable or unreadable".into());
                details_panel = details_panel
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(format!("Server title at conflict: {server_title}")),
                    )
                    .child(
                        page_button("use-server-title", light, ButtonStyle::Secondary)
                            .child("Use server title")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_summary(SummaryResolution::UseServer);
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("keep-local-title", light, ButtonStyle::Secondary)
                            .child("Keep my title")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_summary(SummaryResolution::KeepLocal);
                                cx.notify();
                            })),
                    );
            } else if editable {
                details_panel = details_panel.child(
                    page_button("edit-remote-summary", light, ButtonStyle::Secondary)
                        .child("Edit title")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.can_change_selection() {
                                cx.notify();
                                return;
                            }
                            if let (Some(task), Some(input)) =
                                (&this.selected_remote, &this.remote_input)
                            {
                                let title = task.todo.summary.clone().unwrap_or_default();
                                input.update(cx, |state, cx| state.set_value(&title, window, cx));
                                input.update(cx, |state, cx| state.focus(window, cx));
                                this.editing_remote = true;
                                this.error = None;
                            }
                            cx.notify();
                        })),
                );
            } else if task.unavailable {
                details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(
                    "Local draft retained. The server item is unavailable or changed identity.",
                ));
            }
            if let Some(draft) = remote_view
                .and_then(|view| view.properties.get(&task.url))
                .filter(|d| d.blocked)
            {
                let revision = draft.revision.clone();
                let list = draft.list_id.clone();
                details_panel = details_panel
                    .child("Nextcloud could not confirm this edit. Your local copy is shown.")
                    .child(
                        page_button("discard-property", light, ButtonStyle::Secondary)
                            .child("Discard pending edit and refresh")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(store) = &this.store {
                                    match store.discard_blocked_property(&revision) {
                                        Ok(()) => {
                                            this.pending =
                                                store.pending_count().unwrap_or(this.pending);
                                            this.selected_remote = None;
                                            *this
                                                .view_generation
                                                .entry(list.clone())
                                                .or_default() += 1;
                                            if let Ok(view) = crate::remote_view(store, &list) {
                                                this.remote_views.insert(list.clone(), view);
                                            }
                                            if let Some(list) =
                                                this.lists.iter().find(|l| l.id == list).cloned()
                                            {
                                                this.load_remote(list, cx);
                                            }
                                        }
                                        Err(e) => this.error = Some(e.to_string()),
                                    }
                                }
                                cx.notify();
                            })),
                    );
            }
            if task.draft_revision.is_some() {
                details_panel = details_panel.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(
                            "Title edit is saved locally and awaiting synchronization or review.",
                        ),
                );
            }
            if task.completion_revision.is_some() {
                details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(
                    "Completion change is saved locally and awaiting synchronization or review.",
                ));
            }
            if task.priority_revision.is_some() {
                details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(
                    "Priority change is saved locally and awaiting synchronization or review.",
                ));
            }
            if let Some(conflict) = &task.priority_conflict {
                let server_priority = tasks_ical::parse_resource(&conflict.remote_body)
                    .ok()
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .and_then(|task| task.priority.map(|priority| priority.value))
                    .unwrap_or_else(|| "not specified or unavailable".into());
                details_panel = details_panel
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(format!("Server priority at conflict: {server_priority}")),
                    )
                    .child(
                        page_button("use-server-priority", light, ButtonStyle::Secondary)
                            .child("Use server priority")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_priority(SummaryResolution::UseServer);
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("keep-local-priority", light, ButtonStyle::Secondary)
                            .child("Keep my priority")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_priority(SummaryResolution::KeepLocal);
                                cx.notify();
                            })),
                    );
            } else if !self.editing_remote
                && !task.unavailable
                && task.deletion_id.is_none()
                && task.todo.recurrence_id.is_none()
                && selected_list
                    .as_ref()
                    .is_some_and(|list| list.writable == Some(true))
            {
                let mut options = div().flex().flex_wrap().gap_1();
                for priority in 0..=9u8 {
                    options = options.child(
                        action_button(format!("priority-{priority}"))
                            .w(px(22.))
                            .px_0()
                            .justify_center()
                            .text_sm()
                            .text_color(rgb(palette(light, ACCENT)))
                            .child(priority.to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_remote_priority(priority);
                                this.schedule_upload(cx);
                                cx.notify();
                            })),
                    );
                }
                details_panel = details_panel
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child("Set priority (0 = none, 1 = highest)"),
                    )
                    .child(options);
            }
            if let Some(fire_at) =
                cards::device_time(self.store.as_ref(), self.selected_list.as_deref(), task)
            {
                let server_reminder = match remote_view.and_then(|view| {
                    view.server_times
                        .get(&(task.url.clone(), task.etag.clone()))
                }) {
                    Some(Some(at)) if !task.unavailable => {
                        format_reminder_time(*at).unwrap_or_else(|| "Unavailable".into())
                    }
                    Some(None) if !task.unavailable => "Not set".into(),
                    _ => "Unavailable; server alarm needs review".into(),
                };
                details_panel = details_panel.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(format!("Server reminder: {server_reminder}")),
                );
                let draft = reminder_requests.as_ref().ok().and_then(|requests| {
                    requests
                        .iter()
                        .find(|draft| draft.remote_url == task.url && draft.uid == task.todo.uid)
                });
                if let (Some(draft), Some(list)) = (draft, selected_list.clone()) {
                    let desired = draft
                        .fire_at
                        .and_then(format_reminder_time)
                        .unwrap_or_else(|| "Clear server reminder".into());
                    let observation = if draft.state == "conflict" {
                        draft
                            .remote_body
                            .as_deref()
                            .map(|body| match tasks_ical::server_reminder(body) {
                                Ok(Some(at)) => format_reminder_time(at.timestamp())
                                    .unwrap_or_else(|| "Unavailable".into()),
                                Ok(None) => "Not set".into(),
                                Err(_) => "Unreadable or modified alarm".into(),
                            })
                            .unwrap_or_else(|| "Server task missing".into())
                    } else {
                        String::new()
                    };
                    details_panel = details_panel.child(
                        div()
                            .text_sm()
                            .child(format!("Saved server request: {desired} — {}", draft.state)),
                    );
                    if draft.state == "conflict" {
                        details_panel = details_panel.child(div().text_sm().child(format!("Reviewed server reminder: {observation}. Cancel this request, refresh, and create a new request to apply changes.")));
                    }
                    if matches!(draft.state.as_str(), "pending" | "prepared" | "unknown") {
                        let label = if draft.state == "unknown" {
                            "Review uncertain server request"
                        } else {
                            "Send saved server request"
                        };
                        let id = draft.id.clone();
                        let list = list.clone();
                        details_panel = details_panel.child(
                            page_button("process-server-reminder", light, ButtonStyle::Primary)
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.process_server_reminder(list.clone(), id.clone(), cx);
                                    cx.notify();
                                })),
                        );
                    }
                    if matches!(draft.state.as_str(), "pending" | "prepared" | "conflict") {
                        let id = draft.id.clone();
                        let account = list.account_id.clone();
                        details_panel = details_panel.child(
                            page_button("cancel-server-request", light, ButtonStyle::Secondary)
                                .child("Cancel saved server request")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(store) = this.store.as_mut() {
                                        match store.cancel_server_reminder(&account, &id) {
                                            Ok(()) => {
                                                if let Ok(count) = store.pending_count() {
                                                    this.pending = count;
                                                }
                                            }
                                            Err(error) => {
                                                this.error = Some(format!(
                                                    "Could not cancel server request: {error}"
                                                ))
                                            }
                                        }
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                }
                let display = fire_at
                    .and_then(format_reminder_time)
                    .unwrap_or_else(|| "Not set".into());
                details_panel = details_panel.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(format!("Local reminder: {display}")),
                );
                if self.editing_reminder {
                    if let Some(input) = &self.reminder_input {
                        details_panel = details_panel.child(date_field(input,light,cx))
                            .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Pick a date and edit the time. Local reminders require the app to be running."))
                            .child(page_button("save-remote-local-reminder",light,ButtonStyle::Primary).child("Save local reminder").on_click(cx.listener(|this, _, _, cx| { if let Some(input) = &this.reminder_input { let value = input.read(cx).value().to_string(); this.save_remote_reminder(&value); } cx.notify(); })))
                            .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Save a server request for later review and sending. An empty value requests removal of this app's server reminder. Your local reminder is unchanged."))
                            .child(page_button("send-server-reminder",light,ButtonStyle::Secondary).child("Save server reminder").on_click(cx.listener(|this, _, _, cx| { if let Some(input) = &this.reminder_input { let value = input.read(cx).value().to_string(); this.queue_server_reminder(&value,cx); } cx.notify(); })))
                            .child(page_button("cancel-remote-local-reminder",light,ButtonStyle::Secondary).child("Cancel").on_click(cx.listener(|this, _, _, cx| { this.editing_reminder = false; this.reminder_edit_expected = None; this.error = None; cx.notify(); })));
                    }
                } else if !self.editing_remote
                    && !self.editing_due
                    && !self.editing_description
                    && !task.unavailable
                    && task.deletion_id.is_none()
                    && task.todo.recurrence_id.is_none()
                    && task.todo.recurrence_rule.is_none()
                    && !task.todo.has_recurrence_dates
                {
                    details_panel = details_panel.child(
                        page_button("edit-remote-local-reminder", light, ButtonStyle::Secondary)
                            .child("Edit reminders…")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !this.can_change_selection() {
                                    cx.notify();
                                    return;
                                }
                                if let Some(input) = &this.reminder_input {
                                    let value = cards::reminder_draft(
                                        fire_at,
                                        this.selected_remote
                                            .as_ref()
                                            .and_then(|t| {
                                                t.todo.due.as_ref().or(t.todo.start.as_ref())
                                            })
                                            .map(|d| d.value.as_str()),
                                    );
                                    input.update(cx, |state, cx| {
                                        state.set_value(&value, window, cx)
                                    });
                                    this.reminder_edit_expected = Some(fire_at);
                                    this.picker = Some(calendar::Picker::open(
                                        input,
                                        Field::Reminder,
                                        window,
                                        cx,
                                    ));
                                    this.editing_reminder = true;
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                }
            }
            if task.description_revision.is_some() {
                details_panel = details_panel.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(
                            "Description is saved locally and awaiting synchronization or review.",
                        ),
                );
            }
            if let Some(conflict) = &task.description_conflict {
                let server_description = tasks_ical::parse_resource(&conflict.remote_body)
                    .ok()
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .and_then(|task| task.description)
                    .unwrap_or_else(|| "(empty or unavailable)".into());
                details_panel = details_panel
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(format!(
                                "Server description at conflict:\n{server_description}"
                            )),
                    )
                    .child(
                        page_button("use-server-description", light, ButtonStyle::Secondary)
                            .child("Use server description")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_description(SummaryResolution::UseServer);
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("keep-local-description", light, ButtonStyle::Secondary)
                            .child("Keep my description")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_description(SummaryResolution::KeepLocal);
                                cx.notify();
                            })),
                    );
            } else if self.editing_description {
                if let Some(input) = &self.description_input {
                    details_panel = details_panel
                        .child(description_field(input, light, cx))
                        .child(
                            page_button("save-remote-description", light, ButtonStyle::Primary)
                                .child("Save description")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(input) = &this.description_input {
                                        let value = input.read(cx).value().to_string();
                                        this.save_remote_description(&value);
                                        this.schedule_upload(cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            page_button("cancel-remote-description", light, ButtonStyle::Secondary)
                                .child("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing_description = false;
                                    this.error = None;
                                    cx.notify();
                                })),
                        );
                }
            } else if !self.editing_remote
                && !self.editing_due
                && !task.unavailable
                && task.deletion_id.is_none()
                && task.todo.recurrence_id.is_none()
                && selected_list
                    .as_ref()
                    .is_some_and(|list| list.writable == Some(true))
            {
                details_panel = details_panel.child(
                    page_button("edit-remote-description", light, ButtonStyle::Secondary)
                        .child("Edit description…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.can_change_selection() {
                                cx.notify();
                                return;
                            }
                            if let (Some(task), Some(input)) =
                                (&this.selected_remote, &this.description_input)
                            {
                                input.update(cx, |state, cx| {
                                    state.set_value(
                                        task.todo.description.as_deref().unwrap_or(""),
                                        window,
                                        cx,
                                    )
                                });
                                input.update(cx, |state, cx| state.focus(window, cx));
                                this.editing_description = true;
                                this.error = None;
                            }
                            cx.notify();
                        })),
                );
            }
            if task.due_date_revision.is_some() {
                details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(
                    "Due-date change is saved locally and awaiting synchronization or review.",
                ));
            }
            if let Some(conflict) = &task.due_date_conflict {
                let server_due = tasks_ical::parse_resource(&conflict.remote_body)
                    .ok()
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .and_then(|task| task.due.map(|due| due.value))
                    .unwrap_or_else(|| "not set or unavailable".into());
                details_panel = details_panel
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(format!("Server due date at conflict: {server_due}")),
                    )
                    .child(
                        page_button("use-server-due-date", light, ButtonStyle::Secondary)
                            .child("Use server due date")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_due_date(SummaryResolution::UseServer);
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("keep-local-due-date", light, ButtonStyle::Secondary)
                            .child("Keep my due date")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_due_date(SummaryResolution::KeepLocal);
                                cx.notify();
                            })),
                    );
            } else if self.editing_due {
                if let Some(input) = &self.due_input {
                    details_panel = details_panel
                        .child(date_field(input, light, cx))
                        .child(
                            page_button("save-remote-due", light, ButtonStyle::Primary)
                                .child("Save due date")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(input) = &this.due_input {
                                        let value = input.read(cx).value().to_string();
                                        this.set_remote_due_date(&value);
                                        this.schedule_upload(cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            page_button("cancel-remote-due", light, ButtonStyle::Secondary)
                                .child("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing_due = false;
                                    this.error = None;
                                    cx.notify();
                                })),
                        );
                }
            } else if !self.editing_remote
                && !task.unavailable
                && task.deletion_id.is_none()
                && task.todo.recurrence_id.is_none()
                && selected_list
                    .as_ref()
                    .is_some_and(|list| list.writable == Some(true))
            {
                if let Some(value) = editable_due_date(&task.todo) {
                    details_panel = details_panel.child(
                        page_button("edit-remote-due", light, ButtonStyle::Secondary)
                            .child("Choose due date")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !this.can_change_selection() {
                                    cx.notify();
                                    return;
                                }
                                if let Some(input) = &this.due_input {
                                    input.update(cx, |state, cx| {
                                        state.set_value(&value, window, cx)
                                    });
                                    this.picker =
                                        Some(calendar::Picker::open(input, Field::Due, window, cx));
                                    this.editing_due = true;
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                } else {
                    details_panel = details_panel.child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child("Timed or customized due dates are read-only."),
                    );
                }
            }
            if let Some(conflict) = &task.completion_conflict {
                let server_status = tasks_ical::parse_resource(&conflict.remote_body)
                    .ok()
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .map(|task| {
                        format!(
                            "{}; {}%",
                            self.status_name(filters::category(&task)),
                            task.percent_complete
                                .as_ref()
                                .map(|value| value.value.as_str())
                                .unwrap_or("unknown")
                        )
                    })
                    .unwrap_or_else(|| "unavailable or unreadable".into());
                details_panel = details_panel
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette(light, MUTED)))
                            .child(format!("Server completion at conflict: {server_status}")),
                    )
                    .child(
                        page_button("use-server-completion", light, ButtonStyle::Secondary)
                            .child("Use server completion")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_completion(SummaryResolution::UseServer);
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("keep-local-completion", light, ButtonStyle::Secondary)
                            .child("Keep my completion")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.resolve_completion(SummaryResolution::KeepLocal);
                                cx.notify();
                            })),
                    );
            }
            if !self.editing_remote
                && !task.unavailable
                && task.completion_conflict.is_none()
                && task.deletion_id.is_none()
                && task.completion_allowed
                && selected_list
                    .as_ref()
                    .is_some_and(|list| list.writable == Some(true))
            {
                let label = if task.todo.status.as_deref() == Some("COMPLETED") {
                    "Reopen task locally"
                } else {
                    "Complete task locally"
                };
                details_panel = details_panel.child(
                    page_button("toggle-remote-completion", light, ButtonStyle::Secondary)
                        .child(label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_remote_completion(cx);
                            cx.notify();
                        })),
                );
            }
            if !self.editing_remote
                && !self.editing_due
                && !self.editing_description
                && !self.editing_reminder
            {
                if task.deletion_id.is_some() {
                    if let Some(conflict) = &task.deletion_conflict {
                        let server_title = tasks_ical::parse_resource(&conflict.remote_body)
                            .ok()
                            .and_then(|tasks| {
                                tasks.into_iter().find(|task| task.recurrence_id.is_none())
                            })
                            .and_then(|task| task.summary)
                            .unwrap_or_else(|| "Unavailable or unreadable".into());
                        details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(format!("The server task changed before deletion. Server title: {server_title}.")))
                            .child(page_button("keep-server-deletion",light,ButtonStyle::Secondary).child("Keep server task").on_click(cx.listener(|this, _, _, cx| { this.resolve_deletion(SummaryResolution::UseServer); cx.notify(); })));
                        if self.confirm_remote_delete {
                            details_panel = details_panel
                                .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(
                                    "Delete the changed server task after checking it again?",
                                ))
                                .child(
                                    page_button("confirm-changed-deletion",light,ButtonStyle::Danger)
                                        .child("Confirm deletion of changed task")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.resolve_deletion(SummaryResolution::KeepLocal);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    page_button("cancel-changed-deletion",light,ButtonStyle::Secondary)
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_remote_delete = false;
                                            cx.notify();
                                        })),
                                );
                        } else {
                            details_panel = details_panel.child(
                                page_button("delete-changed-task", light, ButtonStyle::Danger)
                                    .child("Delete changed task…")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_remote_delete = true;
                                        cx.notify();
                                    })),
                            );
                        }
                    } else if matches!(task.deletion_state.as_deref(), Some("pending" | "prepared"))
                    {
                        details_panel = details_panel
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette(light, MUTED)))
                                    .child(
                                        "Deletion is queued and may be sent during the next sync.",
                                    ),
                            )
                            .child(
                                page_button("undo-remote-deletion", light, ButtonStyle::Secondary)
                                    .child("Undo queued deletion")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.change_remote_deletion(true);
                                        cx.notify();
                                    })),
                            );
                    } else {
                        details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Deletion is in flight or its outcome is unknown. The app will not retry it blindly."));
                        if let Some(observation) = &task.deletion_observation {
                            if observation.status == "missing" {
                                details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(format!("Server reported the item missing at {} UTC. This may also reflect access changes and does not prove deletion.", observation.observed_at)));
                                if self.confirm_remote_delete {
                                    details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Stop tracking this deletion based on that observation? The original data remains in history."))
                                        .child(page_button("accept-missing-deletion",light,ButtonStyle::Danger).child("Confirm stop tracking").on_click(cx.listener(|this, _, _, cx| { this.resolve_observed_deletion(false); cx.notify(); })))
                                        .child(page_button("cancel-accept-missing",light,ButtonStyle::Secondary).child("Cancel").on_click(cx.listener(|this, _, _, cx| { this.confirm_remote_delete = false; cx.notify(); })));
                                } else {
                                    details_panel = details_panel.child(
                                        page_button(
                                            "review-missing-deletion",
                                            light,
                                            ButtonStyle::Secondary,
                                        )
                                        .child("Review missing item…")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.confirm_remote_delete = true;
                                                cx.notify();
                                            }),
                                        ),
                                    );
                                }
                            } else if observation.status == "unchanged" {
                                details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(format!("The original server item was still present at {} UTC. The deletion remains unresolved.", observation.observed_at)));
                                if self.confirm_remote_delete {
                                    details_panel = details_panel.child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("The prior request may still take effect. Queue another conditional deletion?"))
                                        .child(page_button("confirm-retry-unknown-deletion",light,ButtonStyle::Primary).child("Confirm retry").on_click(cx.listener(|this, _, _, cx| { this.resolve_observed_deletion(true); cx.notify(); })))
                                        .child(page_button("cancel-retry-unknown-deletion",light,ButtonStyle::Secondary).child("Cancel").on_click(cx.listener(|this, _, _, cx| { this.confirm_remote_delete = false; cx.notify(); })));
                                } else {
                                    details_panel = details_panel.child(
                                        page_button(
                                            "review-retry-unknown-deletion",
                                            light,
                                            ButtonStyle::Secondary,
                                        )
                                        .child("Review retry…")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.confirm_remote_delete = true;
                                                cx.notify();
                                            }),
                                        ),
                                    );
                                }
                            }
                        }
                    }
                } else if !task.unavailable
                    && task.completion_allowed
                    && task.draft_revision.is_none()
                    && task.completion_revision.is_none()
                    && task.priority_revision.is_none()
                    && selected_list
                        .as_ref()
                        .is_some_and(|list| list.can_delete == Some(true))
                {
                    if self.confirm_remote_delete {
                        details_panel = details_panel
                            .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(
                                "Queue deletion of this task? It may be sent during the next sync.",
                            ))
                            .child(
                                page_button("confirm-remote-deletion",light,ButtonStyle::Danger)
                                    .child("Queue deletion")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.change_remote_deletion(false); this.schedule_upload(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                page_button("cancel-remote-deletion",light,ButtonStyle::Secondary)
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_remote_delete = false;
                                        cx.notify();
                                    })),
                            );
                    } else {
                        details_panel = details_panel.child(
                            page_button("delete-remote-task", light, ButtonStyle::Danger)
                                .child("Delete task…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_remote_delete = true;
                                    cx.notify();
                                })),
                        );
                    }
                }
            }
        }
        if let Some(task) = &self.selected_task {
            let local = self
                .lists
                .iter()
                .find(|list| list.id == task.list_id)
                .is_some_and(|list| list.local_only);
            if !local
                && task.due_date.is_some()
                && !task.completed
                && !self.editing_due
                && !self.editing_remote
                && !self.editing_description
                && !self.editing_reminder
            {
                details_panel = details_panel
                    .child(div().text_sm().child(format!(
                        "Recurrence: {}",
                        task.recurrence_rule.as_deref().unwrap_or("None")
                    )))
                    .child(
                        page_button("repeat-daily-twice", light, ButtonStyle::Secondary)
                            .child("Repeat daily, 2 occurrences")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_local_recurrence(Some("FREQ=DAILY;COUNT=2"));
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("repeat-weekly-twice", light, ButtonStyle::Secondary)
                            .child("Repeat weekly, 2 occurrences")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_local_recurrence(Some("FREQ=WEEKLY;COUNT=2"));
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button("clear-recurrence", light, ButtonStyle::Secondary)
                            .child("Remove recurrence")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_local_recurrence(None);
                                cx.notify();
                            })),
                    );
            }
            if local
                || remote_view
                    .and_then(|view| view.creation_conflicts.get(&task.id))
                    .is_none()
            {
                if self.editing_remote {
                    if let Some(input) = &self.remote_input {
                        details_panel = details_panel
                            .child(text_field(input, light, cx))
                            .child(
                                page_button("save-local-title", light, ButtonStyle::Primary)
                                    .child("Save local edit")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(input) = &this.remote_input {
                                            let title = input.read(cx).value().to_string();
                                            this.save_local_title(&title);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                page_button("cancel-local-title", light, ButtonStyle::Secondary)
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_remote = false;
                                        this.error = None;
                                        cx.notify();
                                    })),
                            );
                    }
                } else if !self.editing_due {
                    details_panel = details_panel.child(
                        page_button("edit-local-title", light, ButtonStyle::Secondary)
                            .child("Edit title")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.can_change_selection() {
                                    cx.notify();
                                    return;
                                }
                                if let (Some(task), Some(input)) =
                                    (&this.selected_task, &this.remote_input)
                                {
                                    input.update(cx, |state, cx| {
                                        state.set_value(&task.title, window, cx)
                                    });
                                    input.update(cx, |state, cx| state.focus(window, cx));
                                    this.editing_remote = true;
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                }
                if self.editing_reminder {
                    if let Some(input) = &self.reminder_input {
                        details_panel = details_panel.child(date_field(input,light,cx))
                            .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child("Pick a date and edit the time. Local reminders require the app to be running."))
                            .child(page_button("save-local-reminder",light,ButtonStyle::Primary).child("Save local reminder").on_click(cx.listener(|this, _, _, cx| { if let Some(input) = &this.reminder_input { let value = input.read(cx).value().to_string(); this.save_local_reminder(&value); } cx.notify(); })))
                            .child(page_button("cancel-local-reminder",light,ButtonStyle::Secondary).child("Cancel").on_click(cx.listener(|this, _, _, cx| { this.editing_reminder = false; this.error = None; cx.notify(); })));
                    }
                } else if !self.editing_remote
                    && !self.editing_due
                    && !self.editing_description
                    && !task.completed
                {
                    details_panel = details_panel.child(
                        page_button("edit-local-reminder", light, ButtonStyle::Secondary)
                            .child("Set local reminder")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.can_change_selection() {
                                    cx.notify();
                                    return;
                                }
                                if let (Some(task), Some(input)) =
                                    (&this.selected_task, &this.reminder_input)
                                {
                                    let details = this
                                        .store
                                        .as_ref()
                                        .and_then(|store| store.task_details(&task.id).ok());
                                    let value = cards::reminder_draft(
                                        task.local_reminder_at,
                                        task.due_date
                                            .as_deref()
                                            .or_else(|| details.as_ref()?.start_date.as_deref()),
                                    );
                                    input.update(cx, |state, cx| {
                                        state.set_value(&value, window, cx)
                                    });
                                    this.picker = Some(calendar::Picker::open(
                                        input,
                                        Field::Reminder,
                                        window,
                                        cx,
                                    ));
                                    this.editing_reminder = true;
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                }
                if self.editing_description {
                    if let Some(input) = &self.description_input {
                        details_panel = details_panel
                            .child(description_field(input, light, cx))
                            .child(
                                page_button("save-local-description", light, ButtonStyle::Primary)
                                    .child("Save description")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(input) = &this.description_input {
                                            let value = input.read(cx).value().to_string();
                                            this.save_local_description(&value);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                page_button(
                                    "cancel-local-description",
                                    light,
                                    ButtonStyle::Secondary,
                                )
                                .child("Cancel")
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.editing_description = false;
                                        this.error = None;
                                        cx.notify();
                                    },
                                )),
                            );
                    }
                } else if !self.editing_remote && !self.editing_due {
                    details_panel = details_panel.child(
                        page_button("edit-local-description", light, ButtonStyle::Secondary)
                            .child("Edit description…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.can_change_selection() {
                                    cx.notify();
                                    return;
                                }
                                if let (Some(task), Some(input)) =
                                    (&this.selected_task, &this.description_input)
                                {
                                    input.update(cx, |state, cx| {
                                        state.set_value(&task.description, window, cx)
                                    });
                                    input.update(cx, |state, cx| state.focus(window, cx));
                                    this.editing_description = true;
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                }
                if self.editing_due {
                    if let Some(input) = &self.due_input {
                        details_panel = details_panel
                            .child(date_field(input, light, cx))
                            .child(
                                page_button("save-local-due", light, ButtonStyle::Primary)
                                    .child("Save due date")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(input) = &this.due_input {
                                            let value = input.read(cx).value().to_string();
                                            this.save_local_due_date(&value);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                page_button("cancel-local-due", light, ButtonStyle::Secondary)
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_due = false;
                                        this.error = None;
                                        cx.notify();
                                    })),
                            );
                    }
                } else if !self.editing_remote && !self.editing_description {
                    details_panel = details_panel.child(
                        page_button("edit-local-due", light, ButtonStyle::Secondary)
                            .child("Choose due date")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.can_change_selection() {
                                    cx.notify();
                                    return;
                                }
                                if let (Some(task), Some(input)) =
                                    (&this.selected_task, &this.due_input)
                                {
                                    input.update(cx, |state, cx| {
                                        state.set_value(
                                            task.due_date.as_deref().unwrap_or(""),
                                            window,
                                            cx,
                                        )
                                    });
                                    this.picker =
                                        Some(calendar::Picker::open(input, Field::Due, window, cx));
                                    this.editing_due = true;
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                }
                if !self.editing_remote
                    && !self.editing_due
                    && !self.editing_description
                    && !self.editing_reminder
                {
                    let mut options = div().flex().flex_wrap().gap_1();
                    for priority in 0..=9u8 {
                        options = options.child(
                            action_button(format!("local-priority-{priority}"))
                                .w(px(22.))
                                .px_0()
                                .justify_center()
                                .text_sm()
                                .text_color(rgb(palette(light, ACCENT)))
                                .child(priority.to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_selected_task_priority(priority);
                                    cx.notify();
                                })),
                        );
                    }
                    details_panel = details_panel
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(palette(light, MUTED)))
                                .child("Set priority (0 = none, 1 = highest)"),
                        )
                        .child(options);
                }
                let label = if task.completed {
                    "Reopen task"
                } else {
                    "Complete task"
                };
                if !self.editing_remote
                    && !self.editing_due
                    && !self.editing_description
                    && !self.editing_reminder
                {
                    details_panel = details_panel.child(
                        page_button("toggle-completion", light, ButtonStyle::Secondary)
                            .child(label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_selected_completion();
                                cx.notify();
                            })),
                    );
                }
                if !self.editing_remote
                    && !self.editing_due
                    && !self.editing_description
                    && !self.editing_reminder
                {
                    if self.confirm_remote_delete {
                        details_panel = details_panel
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette(light, MUTED)))
                                    .child(if local {
                                        "Delete this local task?"
                                    } else {
                                        "Remove this unsent task from this device?"
                                    }),
                            )
                            .child(
                                page_button("confirm-cancel-creation", light, ButtonStyle::Danger)
                                    .child("Remove task")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_selected_creation();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                page_button(
                                    "cancel-cancel-creation",
                                    light,
                                    ButtonStyle::Secondary,
                                )
                                .child("Cancel")
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm_remote_delete = false;
                                        cx.notify();
                                    },
                                )),
                            );
                    } else {
                        details_panel = details_panel.child(
                            page_button("cancel-creation", light, ButtonStyle::Danger)
                                .child("Delete task…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_remote_delete = true;
                                    cx.notify();
                                })),
                        );
                    }
                }
            } else if let Some(conflict) =
                remote_view.and_then(|view| view.creation_conflicts.get(&task.id))
            {
                let server_title = tasks_ical::parse_resource(&conflict.remote_body)
                    .ok()
                    .and_then(|tasks| tasks.into_iter().find(|task| task.recurrence_id.is_none()))
                    .and_then(|task| task.summary)
                    .unwrap_or_else(|| "Unavailable or unreadable".into());
                details_panel = details_panel
                    .child(div().text_sm().text_color(rgb(palette(light, MUTED))).child(format!("A different server item occupies the original URL. Server title: {server_title}. Creating a separate copy may produce another task.")))
                    .child(page_button("retry-creation-as-copy",light,ButtonStyle::Secondary).child("Create a separate copy").on_click(cx.listener(|this, _, _, cx| { this.retry_conflicted_creation(); cx.notify(); })));
            }
        }
        let mut main_panel = div()
            .id("tasks-main")
            .flex_1()
            .min_w(px(330.))
            .h_full()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette(light, ACCENT)))
                            .child(title),
                    )
                    .when(self.selected_list.is_some(), |d| {
                        d.child(self.sorting.controls(light, cx))
                    })
                    .when(!status.is_empty(), |d| {
                        d.child(
                            div()
                                .text_sm()
                                .text_color(rgb(palette(light, MUTED)))
                                .child(status.clone()),
                        )
                    }),
            );
        if self.selected_list.is_some() {
            main_panel = main_panel.child(self.filter_bar(light, remote_view, cx));
        }
        if let Err(error) = &reminder_requests {
            main_panel =
                main_panel.child(format!("Could not load saved server reminders: {error}"));
        }
        if let (Some(list), Ok(drafts)) = (selected_list.as_ref(), reminder_requests) {
            for draft in drafts {
                let desired = draft
                    .fire_at
                    .and_then(format_reminder_time)
                    .unwrap_or_else(|| "Clear server reminder".into());
                let task_name = tasks_ical::parse_resource(&draft.base_body)
                    .ok()
                    .and_then(|todos| todos.into_iter().find(|todo| todo.uid == draft.uid))
                    .and_then(|todo| todo.summary)
                    .unwrap_or_else(|| draft.remote_url.clone());
                let mut request_panel = div().text_sm().child(format!(
                    "Server reminder request: {desired} — {}\nTask: {}",
                    draft.state, task_name
                ));
                if draft.state == "unknown" {
                    request_panel = request_panel.child(div().child("The server may have applied this request. Review it before sending or cancelling."));
                }
                if draft.state == "conflict" {
                    let observed = draft
                        .remote_body
                        .as_deref()
                        .map(|body| match tasks_ical::server_reminder(body) {
                            Ok(Some(at)) => format_reminder_time(at.timestamp())
                                .unwrap_or_else(|| "Unavailable".into()),
                            Ok(None) => "Not set".into(),
                            Err(_) => "Unreadable or modified".into(),
                        })
                        .unwrap_or_else(|| "Task missing".into());
                    request_panel = request_panel.child(div().child(format!("Reviewed server reminder: {observed}. Cancel, refresh, and create a new request to apply a change.")));
                }
                if matches!(draft.state.as_str(), "pending" | "prepared" | "unknown") {
                    let label = if draft.state == "unknown" {
                        "Review uncertain request"
                    } else {
                        "Send request"
                    };
                    let id = draft.id.clone();
                    let request_list = list.clone();
                    request_panel = request_panel.child(
                        page_button(
                            format!("server-request-process-{id}"),
                            light,
                            ButtonStyle::Primary,
                        )
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.process_server_reminder(request_list.clone(), id.clone(), cx);
                            cx.notify();
                        })),
                    );
                }
                if matches!(draft.state.as_str(), "pending" | "prepared" | "conflict") {
                    let id = draft.id.clone();
                    let account = list.account_id.clone();
                    let label = "Cancel request";
                    request_panel = request_panel.child(
                        page_button(
                            format!("server-request-cancel-{id}"),
                            light,
                            ButtonStyle::Secondary,
                        )
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(store) = this.store.as_mut() {
                                match store.cancel_server_reminder(&account, &id) {
                                    Ok(()) => {
                                        if let Ok(count) = store.pending_count() {
                                            this.pending = count;
                                        }
                                    }
                                    Err(error) => {
                                        this.error =
                                            Some(format!("Could not cancel request: {error}"))
                                    }
                                }
                            }
                            cx.notify();
                        })),
                    );
                }
                main_panel = main_panel.child(request_panel);
            }
        }
        let compact = window.viewport_size().width < px(760.);
        let mut bar = div()
            .flex()
            .items_center()
            .gap_3()
            .flex_shrink_0()
            .h(px(60.))
            .px_3()
            .bg(rgb(palette(light, SURFACE)))
            .child(
                action_button("toggle-sidebar")
                    .text_xl()
                    .w(px(40.))
                    .justify_center()
                    .child("☰")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_hidden = !this.sidebar_hidden;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette(light, ACCENT)))
                    .child(APP_TITLE),
            )
            .child(div().flex_1());
        if self.screen == Screen::Tasks
            && let Some(input) = &self.search_input
        {
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .w(px(420.))
                    .min_w_0()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(text_field(input, light, cx)))
                    .child(
                        page_button("search-tasks", light, ButtonStyle::Primary)
                            .px_2()
                            .child(if self.search_loading {
                                "Searching…"
                            } else {
                                "Search"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(input) = &this.search_input {
                                    let query = input.read(cx).value().to_string();
                                    this.start_search(query, cx);
                                }
                            })),
                    )
                    .child(
                        page_button("clear-search", light, ButtonStyle::Secondary)
                            .px_2()
                            .child("Clear")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.search_generation = this.search_generation.wrapping_add(1);
                                this.search_loading = false;
                                this.collection = None;
                                this.search_results = None;
                                if let Some(input) = &this.search_input {
                                    input.update(cx, |state, cx| state.set_value("", window, cx));
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        if self.collection.is_none()
            && let Some(results) = &self.search_results
        {
            let mut result_panel = div()
                .id("search-results")
                .max_h(px(200.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(if self.search_truncated {
                            "First 100 cached matches. Refine your search."
                        } else {
                            "Search results from local and cached tasks"
                        }),
                );
            if results.is_empty() {
                result_panel = result_panel.child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child("No cached matches."),
                );
            }
            for (index, hit) in results.iter().enumerate() {
                let hit = hit.clone();
                result_panel = result_panel.child(
                    action_button(format!("search-result-{index}"))
                        .text_color(rgb(palette(light, ACCENT)))
                        .child(hit.label.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_search_hit(hit.clone());
                            cx.notify();
                        })),
                );
            }
            main_panel = main_panel.child(result_panel);
        }
        if let Some(list) = selected_list.filter(|list| !list.local_only) {
            let loading = self.remote_loading.contains(&list.id);
            let syncing = self.sync_loading.contains(&list.id);
            let sync_list = list.clone();
            let mut message = String::new();
            if let Some(view) = remote_view {
                if view.unreadable > 0 {
                    message.push_str(&format!(
                        " {} resources could not be read.",
                        view.unreadable
                    ));
                }
                if let Some(error) = &view.error {
                    message.push_str(&format!(" Refresh failed: {error}"));
                }
            }
            if let Some(status) = self.sync_status.get(&list.id) {
                message.push_str(&format!(" {status}"));
            }
            main_panel = main_panel.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(
                        page_button("refresh-remote-tasks", light, ButtonStyle::Secondary)
                            .px_2()
                            .child(if loading {
                                "Loading tasks…"
                            } else {
                                "↻  Refresh"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_remote(list.clone(), cx)
                            })),
                    )
                    .child(
                        page_button("sync-creations", light, ButtonStyle::Secondary)
                            .px_2()
                            .child(if syncing {
                                "Sending queued tasks…"
                            } else {
                                "Sync pending"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sync_creations(sync_list.clone(), cx)
                            })),
                    )
                    .when(!message.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_color(rgb(palette(light, MUTED)))
                                .child(message.trim().to_owned()),
                        )
                    }),
            );
        }
        if !can_create && self.recurrence_form_list.is_some() {
            main_panel = main_panel.child(
                page_button(
                    "cancel-recurrence-unavailable",
                    light,
                    ButtonStyle::Secondary,
                )
                .child("Cancel recurring task")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.recurrence_form_list = None;
                    this.error = None;
                    cx.notify();
                })),
            );
        }
        main_panel = main_panel.child(rows).child(pager);
        if can_create && let Some(input) = &self.task_input {
            if let Some((id, bulk)) = &self.bulk
                && Some(id) == self.selected_list.as_ref()
            {
                main_panel = main_panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .flex_shrink_0()
                        .child("Add tasks · one title per line")
                        .child(description_field(bulk, light, cx))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    page_button("bulk-save", light, ButtonStyle::Primary)
                                        .child("Add tasks")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some((id, input)) = this.bulk.clone()
                                                && Some(&id) == this.selected_list.as_ref()
                                            {
                                                let text = input.read(cx).value().to_string();
                                                let titles = text
                                                    .lines()
                                                    .map(str::trim)
                                                    .filter(|v| !v.is_empty())
                                                    .collect::<Vec<_>>();
                                                if this.create_titles(&titles) {
                                                    this.bulk = None;
                                                    if let Some(list) = this
                                                        .lists
                                                        .iter()
                                                        .find(|l| l.id == id && !l.local_only)
                                                        .cloned()
                                                    {
                                                        this.sync_creations(list, cx);
                                                    }
                                                }
                                            }
                                            cx.notify()
                                        })),
                                )
                                .child(
                                    page_button("bulk-cancel", light, ButtonStyle::Secondary)
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.bulk = None;
                                            cx.notify()
                                        })),
                                ),
                        ),
                );
            } else if self.recurrence_form_list.is_none() {
                let mut composer = div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .max_w(px(if is_remote { 650. } else { 570. }))
                    .flex_wrap()
                    .child(div().flex_1().min_w_0().child(text_field(input, light, cx)))
                    .child(
                        page_button("add-task", light, ButtonStyle::Primary)
                            .h(px(40.))
                            .px_4()
                            .child("Add")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(input) = this.task_input.clone() {
                                    let title = input.read(cx).value().to_string();
                                    if this.create_local_task(&title) {
                                        input.update(cx, |state, cx| {
                                            state.set_value("", window, cx);
                                            state.focus(window, cx);
                                        });
                                        if let Some(list) = this
                                            .lists
                                            .iter()
                                            .find(|list| {
                                                Some(list.id.as_str())
                                                    == this.selected_list.as_deref()
                                                    && !list.local_only
                                            })
                                            .cloned()
                                        {
                                            this.sync_creations(list, cx);
                                        }
                                    }
                                    cx.notify();
                                }
                            })),
                    );
                if self.lists.iter().any(|list| {
                    Some(list.id.as_str()) == self.selected_list.as_deref() && !list.local_only
                }) {
                    composer = composer.child(
                        page_button("open-recurrence-form", light, ButtonStyle::Secondary)
                            .px_2()
                            .child("Repeat…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(input) = &this.task_input {
                                    input.update(cx, |state, cx| state.focus(window, cx));
                                }
                                if this.can_change_selection() {
                                    this.recurrence_form_list = this.selected_list.clone();
                                    this.frequency = "DAILY";
                                    this.error = None;
                                }
                                cx.notify();
                            })),
                    );
                }
                composer = composer.child(
                    page_button("bulk", light, ButtonStyle::Secondary)
                        .child("Add multiple")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.can_change_selection()
                                && let Some(id) = this.selected_list.clone()
                            {
                                let editor = cx.new(|cx| {
                                    TextareaState::new(window, cx)
                                        .rows(4)
                                        .placeholder("One task per line")
                                });
                                editor.update(cx, |i, cx| i.focus(window, cx));
                                this.bulk = Some((id, editor));
                            }
                            cx.notify()
                        })),
                );
                main_panel = main_panel.child(composer);
            } else if let (Some(date), Some(count)) =
                (&self.recurrence_date_input, &self.recurrence_count_input)
            {
                let first_date = date_field(date, light, cx);
                let mut field = |label: &'static str, input: &Entity<InputState>| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(palette(light, MUTED)))
                                .child(label),
                        )
                        .child(text_field(input, light, cx))
                };
                main_panel = main_panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap_3()
                        .max_w(px(520.))
                        .child(div().flex().child(field("Recurring task title", input)))
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(palette(light, MUTED)))
                                                .child("First date"),
                                        )
                                        .child(first_date),
                                )
                                .child(field("Occurrences", count)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .items_center()
                                .child("Repeat")
                                .flex_wrap()
                                .children(
                                    [
                                        ("DAILY", "Daily"),
                                        ("WEEKLY", "Weekly"),
                                        ("MONTHLY", "Monthly"),
                                        ("YEARLY", "Yearly"),
                                    ]
                                    .into_iter()
                                    .map(|(value, label)| {
                                        action_button(format!("recurrence-{value}"))
                                            .selected(self.frequency == value)
                                            .when(self.frequency == value, |b| {
                                                b.bg(rgb(0x2357b7)).text_color(rgb(0xffffff))
                                            })
                                            .child(label)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.frequency = value;
                                                cx.notify()
                                            }))
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .child(
                                    page_button("submit-recurrence", light, ButtonStyle::Primary)
                                        .child("Create recurring task")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let (Some(title), Some(date), Some(count)) = (
                                                this.task_input.clone(),
                                                this.recurrence_date_input.clone(),
                                                this.recurrence_count_input.clone(),
                                            ) {
                                                let title_value =
                                                    title.read(cx).value().to_string();
                                                let date_value = date.read(cx).value().to_string();
                                                let count_value =
                                                    count.read(cx).value().to_string();
                                                if this.create_recurring_task(
                                                    &title_value,
                                                    date_value.trim(),
                                                    count_value.trim(),
                                                ) {
                                                    title.update(cx, |state, cx| {
                                                        state.set_value("", window, cx)
                                                    });
                                                    date.update(cx, |state, cx| {
                                                        state.set_value("", window, cx)
                                                    });
                                                    count.update(cx, |state, cx| {
                                                        state.set_value("", window, cx)
                                                    });
                                                    if let Some(list) = this
                                                        .lists
                                                        .iter()
                                                        .find(|list| {
                                                            Some(list.id.as_str())
                                                                == this.selected_list.as_deref()
                                                                && !list.local_only
                                                        })
                                                        .cloned()
                                                    {
                                                        this.sync_creations(list, cx);
                                                    }
                                                }
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    page_button("cancel-recurrence", light, ButtonStyle::Secondary)
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.recurrence_form_list = None;
                                            this.error = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
        }
        let show_details = self.selected_task.is_some() || self.selected_remote.is_some();
        let mut body = div()
            .id("workspace")
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .flex()
            .when(!self.sidebar_hidden, |body| body.child(sidebar));
        if self.screen == Screen::Tasks
            && let Some(kind) = self.collection
        {
            body = body.child(self.collection_page(kind, light, cx));
        } else if self.screen == Screen::Tasks {
            body = body
                .when(!compact || !show_details, |b| b.child(main_panel))
                .when(show_details, |panel| panel.child(details_panel));
        } else {
            bar = bar.child(
                self.navigation("return-tasks", "←  Back to tasks", Screen::Tasks, light, cx)
                    .w_auto(),
            );
            let mut page = div()
                .id(if self.screen == Screen::Settings {
                    "settings"
                } else {
                    "connection"
                })
                .flex_1()
                .h_full()
                .overflow_y_scroll()
                .p_6();
            let mut content = div().flex().flex_col().max_w(px(580.)).gap_4().child(
                div()
                    .text_2xl()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if self.screen == Screen::Settings {
                        "Settings"
                    } else {
                        "Connection"
                    }),
            );
            if let Some(error) = &self.error {
                content = content.child(div().text_sm().child(error.clone()));
            }
            if self.screen == Screen::Settings {
                let accounts = if self.accounts.is_empty() {
                    "No accounts connected".to_owned()
                } else {
                    self.accounts
                        .iter()
                        .map(|a| a.username.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let shortcuts = if cfg!(target_os = "macos") {
                    "⌘N  New task     ⌘F  Search     ⌘B  Sidebar     ⌘T  Theme"
                } else {
                    "Ctrl+N  New task     Ctrl+F  Search     Ctrl+B  Sidebar     Ctrl+T  Theme"
                };
                let manage = self
                    .navigation(
                        "manage-connections",
                        "Manage accounts  →",
                        Screen::Connection,
                        light,
                        cx,
                    )
                    .justify_center()
                    .border_1()
                    .border_color(rgb(if light { 0xc8d4e2 } else { 0x435268 }))
                    .bg(rgb(if light { 0xf5f8fc } else { 0x293547 }));
                let mut general = card()
                    .child(heading("General"))
                    .child(
                        setting_switch(
                            "start-at-login",
                            "Start at login",
                            self.startup.enabled,
                            light,
                        )
                        .disabled(self.startup.busy || self.runtime.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_startup(cx))),
                    )
                    .child(self.runtime_settings(light, cx));
                if let Some(error) = &self.startup.error {
                    general = general.child(div().text_sm().child(error.clone()));
                }
                content = content
                    .child(
                        card()
                            .child(heading("Updates"))
                            .child(self.update_settings(light, cx)),
                    )
                    .child(general)
                    .child(self.status_settings(light, cx))
                    .child(settings_page)
                    .child(
                        card()
                            .child(heading("Connection"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(palette(light, MUTED)))
                                    .child(accounts),
                            )
                            .child(manage),
                    )
                    .child(
                        card()
                            .child(heading("Keyboard shortcuts"))
                            .child(div().text_sm().child(shortcuts)),
                    );
            } else {
                content = content.child(connections);
            }
            page = page.child(content);
            body = body.child(page);
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette(light, BACKGROUND)))
            .text_color(rgb(palette(light, FOREGROUND)))
            .child(bar)
            .child(body)
            .when_some(self.picker.as_ref(), |root, picker| {
                root.child(calendar::popup(picker, light, cx))
            })
    }
}

impl Prototype {
    fn focus_task_field(&mut self, search: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = if search {
            self.search_input.clone()
        } else {
            let available = self.lists.iter().any(|list| {
                Some(list.id.as_str()) == self.selected_list.as_deref()
                    && (list.local_only || list.can_create == Some(true))
            });
            if available {
                self.task_input.clone()
            } else {
                self.screen = Screen::Tasks;
                self.error = Some("Select a writable list to add a task.".into());
                cx.notify();
                None
            }
        };
        if let Some(input) = input {
            if window.viewport_size().width < px(760.)
                && (self.selected_task.is_some() || self.selected_remote.is_some())
            {
                if !self.can_change_selection() {
                    cx.notify();
                    return;
                }
                self.selected_remote = None;
                self.selected_task = None;
            }
            if !search {
                self.collection = None;
                self.search_results = None;
                self.search_generation += 1;
                self.search_loading = false;
                self.picker = None;
            }
            self.screen = Screen::Tasks;
            cx.notify();
            input.update(cx, |input, cx| input.focus(window, cx));
        }
    }
}

fn activate_task_window(window: &mut Window) {
    #[cfg(windows)]
    tray::restore(window);
    window.activate_window();
}

fn main() {
    runtime::run();
}

fn desktop(prototype: Prototype, primary: bool) {
    let application = gpui_platform::application();
    #[cfg(target_os = "macos")]
    application.on_reopen(|cx| {
        if let Some(window) = cx.windows().first().copied() {
            let _ = window.update(cx, |_, window, _| activate_task_window(window));
        }
    });
    application.run(move |cx: &mut App| {
        cx.set_app_identity("org.nextcloudtasks.desktop", APP_TITLE);
        gpui_base::init(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(700.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(APP_TITLE);
                let mut prototype = prototype;
                prototype.task_input =
                    Some(cx.new(|cx| InputState::new(window, cx).placeholder("＋  Add a task")));
                prototype.recurrence_date_input =
                    Some(cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD")));
                prototype.recurrence_count_input =
                    Some(cx.new(|cx| {
                        InputState::new(window, cx).placeholder("Number of occurrences")
                    }));
                prototype.search_input =
                    Some(cx.new(|cx| {
                        InputState::new(window, cx).placeholder("Search tasks or #tags")
                    }));
                prototype.server_input =
                    Some(cx.new(|cx| {
                        InputState::new(window, cx).placeholder("https://cloud.example")
                    }));
                prototype.due_input =
                    Some(cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD")));
                prototype.remote_input =
                    Some(cx.new(|cx| InputState::new(window, cx).placeholder("Task title")));
                prototype.description_input = Some(cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .rows(5)
                        .placeholder("Task description")
                }));
                prototype.reminder_input =
                    Some(cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD HH:MM")));
                let view = cx.new(|cx| {
                    prototype.editor.init(window, cx);
                    prototype.status_editor.init(window, cx);
                    prototype.watch_date_fields(window, cx);
                    if let Some(input) = &prototype.search_input {
                        cx.subscribe_in(
                            input,
                            window,
                            |this: &mut Prototype, input, event: &InputEvent, _, cx| {
                                if matches!(
                                    event,
                                    InputEvent::PressEnter {
                                        secondary: false,
                                        shift: false
                                    }
                                ) {
                                    let query = input.read(cx).value().to_string();
                                    this.start_search(query, cx);
                                }
                            },
                        )
                        .detach();
                    }
                    if let Some(input) = &prototype.task_input {
                        cx.subscribe_in(
                            input,
                            window,
                            |this: &mut Prototype, input, event: &InputEvent, window, cx| {
                                if !matches!(
                                    event,
                                    InputEvent::PressEnter {
                                        secondary: false,
                                        shift: false
                                    }
                                ) {
                                    return;
                                }
                                if this.recurrence_form_list.is_some() {
                                    return;
                                }
                                let can_create = this.lists.iter().any(|list| {
                                    Some(list.id.as_str()) == this.selected_list.as_deref()
                                        && (list.local_only || list.can_create == Some(true))
                                });
                                if !can_create {
                                    return;
                                }
                                let title = input.read(cx).value().to_string();
                                if this.create_local_task(&title) {
                                    input.update(cx, |state, cx| state.set_value("", window, cx));
                                    if let Some(list) = this
                                        .lists
                                        .iter()
                                        .find(|list| {
                                            Some(list.id.as_str()) == this.selected_list.as_deref()
                                                && !list.local_only
                                        })
                                        .cloned()
                                    {
                                        this.sync_creations(list, cx);
                                    }
                                }
                                cx.notify();
                            },
                        )
                        .detach();
                    }
                    prototype.start_scheduler(cx);
                    prototype.start_reminder_scheduler(cx);
                    prototype
                });
                let window_handle = window.window_handle();
                if primary {
                    runtime::watch(&view, window_handle, cx);
                }
                #[cfg(windows)]
                {
                    let (tx, rx) = async_channel::unbounded();
                    if tray::install(window, view.read(cx).database_path.as_deref(), tx) {
                        // Observe sync transitions even when the hidden window isn't painting.
                        tray::syncing(view.read(cx).sync_in_progress());
                        cx.observe(&view, |view, cx| {
                            tray::syncing(view.read(cx).sync_in_progress());
                        })
                        .detach();
                        if primary && view.read(cx).error.is_none() {
                            let startup_view = view.downgrade();
                            cx.spawn(async move |cx| {
                                let _ = window_handle.update(cx, |_, window, cx| {
                                    if let Some(view) = startup_view.upgrade() {
                                        tray::hide_on_startup(
                                            window,
                                            view.read(cx).database_path.as_deref(),
                                        );
                                    }
                                });
                            })
                            .detach();
                        }
                        let weak = view.downgrade();
                        cx.spawn(async move |cx| {
                            while let Ok(action) = rx.recv().await {
                                if window_handle
                                    .update(cx, |_, window, cx| {
                                        if let Some(view) = weak.upgrade() {
                                            view.update(cx, |state, cx| match action {
                                                tray::Action::NewTask => {
                                                    state.focus_task_field(false, window, cx)
                                                }
                                                tray::Action::Settings => {
                                                    state.picker = None;
                                                    state.screen = Screen::Settings;
                                                    state.startup.refresh();
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        })
                        .detach();
                    } else {
                        eprintln!(
                            "Windows notification area unavailable. The main window remains usable."
                        );
                    }
                }
                let shortcuts_view = view.downgrade();
                cx.intercept_keystrokes(move |event, window, cx| {
                    let key = &event.keystroke;
                    if let Some(view) = shortcuts_view.upgrade()
                        && !key.modifiers.alt
                        && !key.modifiers.platform
                        && view.read(cx).picker.is_some()
                    {
                        view.update(cx, |state, cx| {
                            state.calendar_key(key.key.as_str(), window, cx)
                        });
                        cx.stop_propagation();
                        return;
                    }
                    if key.key == "tab"
                        && !key.modifiers.control
                        && !key.modifiers.alt
                        && !key.modifiers.platform
                    {
                        if key.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    let Some(action) = shortcut(key) else {
                        return;
                    };
                    let Some(view) = shortcuts_view.upgrade() else {
                        return;
                    };
                    match action {
                        "search" | "new" => {
                            view.update(cx, |state, cx| {
                                state.focus_task_field(action == "search", window, cx);
                            });
                            cx.stop_propagation();
                        }
                        "sidebar" => {
                            view.update(cx, |state, cx| {
                                state.sidebar_hidden = !state.sidebar_hidden;
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                        "theme" => {
                            view.update(cx, |state, cx| {
                                if let Some(path) = state.database_path.as_deref() {
                                    state.error = set_light_theme(path, !light_theme(Some(path)))
                                        .err()
                                        .map(|error| format!("Could not save theme: {error}"));
                                }
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                })
                .detach();
                let weak_view = view.downgrade();
                cx.on_system_notification_response(move |response, cx| {
                    if !response.tag.starts_with("task-") {
                        return;
                    }
                    let _ = window_handle.update(cx, |_, window, cx| {
                        if let Some(view) = weak_view.upgrade() {
                            view.update(cx, |state, cx| {
                                if !state.handle_action(
                                    &response.tag,
                                    response.action_id.as_deref(),
                                    cx,
                                ) {
                                    activate_task_window(window);
                                    if response.action_id.is_none() {
                                        state.open_notification(&response.tag);
                                    }
                                }
                                cx.notify();
                            });
                        }
                    });
                });
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_time_supports_offsets_and_rejects_ambiguous_or_missing_local_times() {
        use chrono::TimeZone;
        let earlier = parse_local_reminder_time("2026-11-01 01:30 -04:00")
            .unwrap()
            .unwrap();
        let later = parse_local_reminder_time("2026-11-01 01:30 -05:00")
            .unwrap()
            .unwrap();
        assert_eq!(later - earlier, 3600);
        let first = chrono::FixedOffset::west_opt(4 * 3600)
            .unwrap()
            .timestamp_opt(earlier, 0)
            .unwrap();
        let second = chrono::FixedOffset::west_opt(5 * 3600)
            .unwrap()
            .timestamp_opt(later, 0)
            .unwrap();
        assert!(
            resolve_reminder_local_time(chrono::MappedLocalTime::Ambiguous(first, second)).is_err()
        );
        assert!(
            resolve_reminder_local_time::<chrono::FixedOffset>(chrono::MappedLocalTime::None)
                .is_err()
        );
        let display = format_reminder_time(earlier).unwrap();
        assert_eq!(parse_local_reminder_time(&display).unwrap(), Some(earlier));
        let display_with_seconds = format_reminder_time(earlier + 17).unwrap();
        assert_eq!(
            parse_local_reminder_time(&display_with_seconds).unwrap(),
            Some(earlier + 17)
        );
        assert!(parse_local_reminder_time("2026-02-29 12:00").is_err());
        assert_eq!(parse_local_reminder_time("").unwrap(), None);
    }

    #[test]
    fn notification_privacy_hides_task_and_list_names() {
        let private = notification_text(true, "Secret list", "Secret task");
        assert_eq!(
            private,
            ("Task reminder".into(), "A task reminder is due.".into())
        );
        let detailed = notification_text(false, "Secret list", "Secret task");
        assert!(detailed.0.contains("Secret list"));
        assert_eq!(detailed.1, "Secret task");
    }

    #[test]
    fn notification_navigation_requires_current_request_and_correct_page() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store.create_list(&account, "Tasks").unwrap();
        for i in 0..31 {
            store.create_task(&list, &format!("Other {i}")).unwrap();
        }
        let task = store.create_task(&list, "Reminder task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        let due = store.due_local_reminders(100).unwrap().remove(0);
        let tag = format!("task-{}-{}", due.task_id, due.revision);
        let lists = store.lists(&account).unwrap();
        assert!(
            notification_search_hit(&store, &lists, &tag)
                .unwrap()
                .is_none()
        );
        assert!(store.claim_local_reminder(&due, 100, None).unwrap());
        let hit = notification_search_hit(&store, &lists, &tag)
            .unwrap()
            .unwrap();
        assert_eq!(hit.page, 1);
        assert!(matches!(hit.identity, SearchIdentity::Local(id) if id == task));
        assert!(snooze_notification(&mut store, &lists, &tag, 300, 101).unwrap());
        assert!(!snooze_notification(&mut store, &lists, &tag, 300, 101).unwrap());
        assert!(store.due_local_reminders(400).unwrap().is_empty());
        assert_eq!(store.due_local_reminders(401).unwrap()[0].fire_at, 401);
        store
            .set_local_reminder(&task, Some(401), Some(200))
            .unwrap();
        assert!(
            notification_search_hit(&store, &lists, &tag)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn notification_completion_uses_guarded_offline_paths() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let local = store.create_list(&account, "Offline").unwrap();
        let task = store.create_task(&local, "Local task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        let due = store.due_local_reminders(100).unwrap().remove(0);
        assert!(store.claim_local_reminder(&due, 100, None).unwrap());
        let tag = format!("task-{}-{}", due.task_id, due.revision);
        let lists = store.lists(&account).unwrap();
        let stale_guard = tasks_core::ReminderGuard {
            id: due.task_id.clone(),
            revision: due.revision,
            uid: due.uid.clone(),
        };
        assert!(snooze_notification(&mut store, &lists, &tag, 300, 101).unwrap());
        assert!(
            store
                .set_local_task_completion_guarded(&task, false, true, Some(&stale_guard))
                .is_err()
        );
        assert!(!store.tasks(&local).unwrap()[0].completed);
        let rescheduled = store.due_local_reminders(401).unwrap().remove(0);
        assert!(store.claim_local_reminder(&rescheduled, 401, None).unwrap());
        let new_tag = format!("task-{}-{}", rescheduled.task_id, rescheduled.revision);
        assert_eq!(
            complete_notification(&mut store, &lists, &new_tag, chrono::Utc::now()).unwrap(),
            Some(local.clone())
        );
        assert!(store.tasks(&local).unwrap()[0].completed);
        assert!(
            complete_notification(&mut store, &lists, &new_tag, chrono::Utc::now())
                .unwrap()
                .is_none()
        );

        let remote = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Remote",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let url = "https://example.test/tasks/a.ics";
        let resource = tasks_core::RemoteResource { url:url.into(), etag:"\"v1\"".into(), icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:server\r\nSUMMARY:Server task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &remote, std::slice::from_ref(&resource))
            .unwrap();
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &remote,
            url,
            "\"v1\"",
            "server",
            None,
            Some(500),
        )
        .unwrap();
        let due = store.due_local_reminders(500).unwrap().remove(0);
        assert!(
            store
                .claim_local_reminder(&due, 500, Some("\"v1\""))
                .unwrap()
        );
        let tag = format!("task-{}-{}", due.task_id, due.revision);
        let lists = store.lists(&account).unwrap();
        let stale_guard = tasks_core::ReminderGuard {
            id: due.task_id.clone(),
            revision: due.revision,
            uid: due.uid.clone(),
        };
        assert!(snooze_notification(&mut store, &lists, &tag, 300, 501).unwrap());
        assert!(
            store
                .save_remote_completion_guarded(
                    &account,
                    &remote,
                    url,
                    "\"v1\"",
                    None,
                    Some("20261218T100000Z"),
                    Some(&stale_guard),
                    Some(&stale_guard.uid)
                )
                .is_err()
        );
        assert!(store.remote_completion_drafts(&remote).unwrap().is_empty());
        let due = store.due_local_reminders(801).unwrap().remove(0);
        assert!(
            store
                .claim_local_reminder(&due, 801, Some("\"v1\""))
                .unwrap()
        );
        let tag = format!("task-{}-{}", due.task_id, due.revision);
        assert_eq!(
            complete_notification(&mut store, &lists, &tag, chrono::Utc::now()).unwrap(),
            Some(remote.clone())
        );
        assert_eq!(store.remote_completion_drafts(&remote).unwrap().len(), 1);
        assert!(
            complete_notification(&mut store, &lists, &tag, chrono::Utc::now())
                .unwrap()
                .is_none()
        );

        let readonly = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/shared/",
                    "Shared",
                    Some(false),
                    Some(false),
                )],
            )
            .unwrap()
            .remove(0);
        let shared_url = "https://example.test/shared/b.ics";
        let shared = tasks_core::RemoteResource { url:shared_url.into(), etag:"\"v1\"".into(), icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:shared\r\nSUMMARY:Shared task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &readonly, &[shared])
            .unwrap();
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &readonly,
            shared_url,
            "\"v1\"",
            "shared",
            None,
            Some(900),
        )
        .unwrap();
        let due = store.due_local_reminders(900).unwrap().remove(0);
        assert!(
            store
                .claim_local_reminder(&due, 900, Some("\"v1\""))
                .unwrap()
        );
        let tag = format!("task-{}-{}", due.task_id, due.revision);
        let lists = store.lists(&account).unwrap();
        assert!(complete_notification(&mut store, &lists, &tag, chrono::Utc::now()).is_err());
        assert!(
            store
                .remote_completion_drafts(&readonly)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn server_created_task_reminder_uses_cached_identity_and_never_queues_a_task() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let url = "https://example.test/tasks/existing.ics";
        let body = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:existing\r\nSUMMARY:Server task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec();
        let resource = tasks_core::RemoteResource {
            url: url.into(),
            etag: "\"v1\"".into(),
            icalendar: body.clone(),
        };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &list,
            url,
            "\"v1\"",
            "existing",
            None,
            Some(100),
        )
        .unwrap();
        assert_eq!(
            store.remote_local_reminder(&list, url, "existing").unwrap(),
            Some(100)
        );
        assert_eq!(store.task_count(&list).unwrap(), 0);
        assert_eq!(store.pending_count().unwrap(), 0);
        assert!(store.check_account_removal(&account).is_err());
        let ready = inspect_due_reminders(&store, 100).unwrap();
        assert_eq!(ready.len(), 1);
        assert!(ready[0].0.remote_only);
        assert_eq!(ready[0].3, "Server task");
        let renamed = tasks_ical::replace_master_summary(&body, "Changed elsewhere").unwrap();
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    url: url.into(),
                    etag: "\"v2\"".into(),
                    icalendar: renamed.clone(),
                }],
            )
            .unwrap();
        assert!(
            !store
                .claim_local_reminder(&ready[0].0, 100, ready[0].1.as_deref())
                .unwrap()
        );
        assert_eq!(
            inspect_due_reminders(&store, 100).unwrap()[0].3,
            "Changed elsewhere"
        );
        let completed =
            tasks_ical::replace_master_completion(&renamed, Some(chrono::Utc::now())).unwrap();
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    url: url.into(),
                    etag: "\"v3\"".into(),
                    icalendar: completed,
                }],
            )
            .unwrap();
        let finished = inspect_due_reminders(&store, 100).unwrap();
        assert!(finished[0].2);
        assert!(
            store
                .clear_completed_local_reminder(&finished[0].0, finished[0].1.as_deref().unwrap())
                .unwrap()
        );
        assert!(store.account_local_reminders(&account).unwrap().is_empty());
        assert!(store.check_account_removal(&account).is_ok());
    }

    #[test]
    fn server_reminder_rejects_reused_resource_and_can_be_explicitly_discarded() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Shared",
                    Some(false),
                    Some(false),
                )],
            )
            .unwrap()
            .remove(0);
        let url = "https://example.test/tasks/existing.ics";
        let original = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:First\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec();
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    url: url.into(),
                    etag: "\"v1\"".into(),
                    icalendar: original,
                }],
            )
            .unwrap();
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &list,
            url,
            "\"v1\"",
            "one",
            None,
            Some(100),
        )
        .unwrap();
        let due = store.due_local_reminders(100).unwrap().remove(0);
        assert!(
            store
                .claim_local_reminder(&due, 100, Some("\"v1\""))
                .unwrap()
        );
        let tag = format!("task-{}-{}", due.task_id, due.revision);
        let lists = store.lists(&account).unwrap();
        assert!(
            matches!(notification_search_hit(&store, &lists, &tag).unwrap().unwrap().identity, SearchIdentity::Remote { ref uid, .. } if uid == "one")
        );
        let old_snapshot = store.account_local_reminders(&account).unwrap();
        let refreshed = store.observed_remote_resources(&list).unwrap().remove(0);
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    etag: "\"v2\"".into(),
                    ..refreshed
                }],
            )
            .unwrap();
        assert!(
            !store
                .snooze_reminder(&due.task_id, due.revision, 1001, Some("\"v1\""))
                .unwrap()
        );
        assert!(snooze_notification(&mut store, &lists, &tag, 900, 101).unwrap());
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &list,
            url,
            "\"v2\"",
            "one",
            Some(1001),
            Some(120),
        )
        .unwrap();
        assert!(
            store
                .clear_account_local_reminders(&account, &old_snapshot)
                .is_err()
        );
        let snapshot = store.account_local_reminders(&account).unwrap();
        let replacement = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:two\r\nSUMMARY:Replacement\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec();
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    url: url.into(),
                    etag: "\"v3\"".into(),
                    icalendar: replacement,
                }],
            )
            .unwrap();
        assert!(inspect_due_reminders(&store, 120).unwrap().is_empty());
        assert!(
            notification_search_hit(&store, &lists, &tag)
                .unwrap()
                .is_none()
        );
        assert!(store.remote_local_reminder(&list, url, "two").is_err());
        assert!(
            tasks_sync::set_linked_remote_reminder(
                &mut store,
                &account,
                &list,
                url,
                "\"v3\"",
                "two",
                None,
                Some(200)
            )
            .is_err()
        );
        store
            .clear_account_local_reminders(&account, &snapshot)
            .unwrap();
        assert!(store.check_account_removal(&account).is_ok());
    }

    #[test]
    fn recurrence_form_validates_date_and_count_without_changing_title() {
        assert_eq!(
            validate_recurrence_form("Title | with pipe", "2028-02-29", "12"),
            Ok(12)
        );
        assert!(validate_recurrence_form(" ", "2028-02-29", "2").is_err());
        assert!(validate_recurrence_form("Title", "2026-02-29", "2").is_err());
        assert!(validate_recurrence_form("Title", "2028-02-29", "0").is_err());
        assert!(validate_recurrence_form("Title", "2028-02-29", "many").is_err());
    }

    #[test]
    fn cached_recurrence_details_use_current_resource_and_reject_exceptions() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let mut resource = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "v1".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nDTSTART;VALUE=DATE:20261224\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        let task = remote_view(&store, &list).unwrap().tasks.remove(0);
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        assert_eq!(
            cached_recurrence_details(&store, &list, &task, today).as_deref(),
            Some("Next occurrence: 2026-12-25")
        );
        resource.etag = "v2".into();
        resource.icalendar = String::from_utf8(resource.icalendar)
            .unwrap()
            .replace("RRULE:", "EXDATE;VALUE=DATE:20261225\r\nRRULE:")
            .into_bytes();
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        assert!(cached_recurrence_details(&store, &list, &task, today).is_none());
        let updated = remote_view(&store, &list).unwrap().tasks.remove(0);
        assert!(cached_recurrence_details(&store, &list, &updated, today).is_none());
    }

    #[test]
    fn task_details_expose_calendar_fields_without_losing_timezone_parameters() {
        let body = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Meeting\r\nDESCRIPTION:Bring notes\r\nDTSTART;TZID=Europe/Paris:20261216T090000\r\nDUE;VALUE=DATE:20261217\r\nPRIORITY:2\r\nPERCENT-COMPLETE:50\r\nLOCATION:Office\\, Room 2\r\nURL:https://example.test/task\r\nCATEGORIES:Work,Planning\r\nCATEGORIES:Important\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let todo = tasks_ical::parse_resource(body).unwrap().remove(0);
        let details = remote_task_details(&todo);
        assert!(details.contains("Start: 20261216T090000 (TZID=Europe/Paris)"));
        assert!(details.contains("Due: 20261217 (VALUE=DATE)"));
        assert!(details.contains("Priority: 2"));
        assert!(details.contains("Progress: 50"));
        assert!(details.contains("Location: Office, Room 2"));
        assert!(details.contains("Categories: Work,Planning, Important"));
        assert!(details.contains("URL: https://example.test/task"));
    }

    #[test]
    fn scheduler_rotates_lists_and_alternates_upload_and_read() {
        let mut scheduler = Scheduler::default();
        let lists = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(scheduler.next(&lists), Some(("a".into(), true)));
        assert_eq!(scheduler.next(&lists), Some(("b".into(), true)));
        assert_eq!(scheduler.next(&lists), Some(("a".into(), false)));
        assert_eq!(scheduler.next(&lists), Some(("b".into(), false)));
        assert!(scheduler.next(&[]).is_none());
        assert_eq!(scheduler.next(&lists), Some(("a".into(), true)));
    }

    #[test]
    fn parent_links_cross_pages_and_resolve_only_in_the_current_list() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store.create_list(&account, "Offline").unwrap();
        let other = store.create_list(&account, "Other").unwrap();
        let parent = store.create_task(&list, "Parent").unwrap();
        for i in 0..PAGE_SIZE {
            store.create_task(&list, &format!("Extra {i}")).unwrap();
        }
        let child = store.create_local_subtask(&list, &parent, "Child").unwrap();
        let items = store.tasks(&list).unwrap();
        let top = items.iter().find(|t| t.id == parent).unwrap();
        let sub = items.iter().find(|t| t.id == child).unwrap();
        let down = task_relatives(&store, &list, Some(top), None, None).unwrap();
        assert_eq!(down.len(), 1);
        assert_eq!(down[0].page, 1);
        assert!(matches!(&down[0].identity,SearchIdentity::Local(id) if id==&child));
        let up = task_relatives(&store, &list, Some(sub), None, None).unwrap();
        assert_eq!(up.len(), 1);
        assert_eq!(up[0].page, 0);
        assert!(matches!(&up[0].identity,SearchIdentity::Local(id) if id==&parent));
        assert!(
            task_relatives(&store, &other, Some(top), None, None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn cached_parent_links_are_bidirectional() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        let resources = [("a",""),("b","RELATED-TO;RELTYPE=PARENT:a\r\n")].map(|(uid,relation)| tasks_core::RemoteResource {
            url:format!("https://example.test/tasks/{uid}.ics"), etag:format!("\"{uid}\""),
            icalendar:format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{uid}\r\nSUMMARY:{uid}\r\n{relation}END:VTODO\r\nEND:VCALENDAR\r\n").into_bytes(),
        });
        store
            .record_remote_inventory(&account, &list, &resources)
            .unwrap();
        let view = remote_view(&store, &list).unwrap();
        for (uid, expected) in [("a", "Subtask · b"), ("b", "Parent · a")] {
            let task = view.tasks.iter().find(|t| t.todo.uid == uid).unwrap();
            assert_eq!(
                cards::cloud_state(task, &view, Some(false), false),
                "Cloud · Synced"
            );
            assert_eq!(
                cards::cloud_state(task, &view, Some(false), true),
                "Cloud · Cached"
            );
            assert_eq!(
                cards::cloud_state(task, &view, Some(true), false),
                "Cloud · Reminder pending"
            );
            let mut draft = task.clone();
            draft.priority_revision = Some(1);
            assert_eq!(
                cards::cloud_state(&draft, &view, Some(false), false),
                "Cloud · Edits pending"
            );
            draft.unavailable = true;
            assert_eq!(
                cards::cloud_state(&draft, &view, Some(false), false),
                "Local draft · Cloud task unavailable"
            );
            let links = task_relatives(&store, &list, None, Some(task), Some(&view)).unwrap();
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].label, expected);
        }
    }

    #[test]
    fn cached_search_finds_offline_tasks_and_remote_drafts_across_accounts() {
        let mut store = Store::in_memory().unwrap();
        let alice = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let bob = store
            .create_account("https://example.test/", "bob")
            .unwrap();
        let local = store.create_list(&alice, "Offline").unwrap();
        for i in 0..31 {
            store.create_task(&local, &format!("Filler {i}")).unwrap();
        }
        store.create_task(&local, "پروژه Offline").unwrap();
        let remote = store
            .register_discovered_lists(
                &bob,
                &[(
                    "https://example.test/tasks/",
                    "Remote",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let resource = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"old\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nDESCRIPTION:Project notes\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&bob, &remote, std::slice::from_ref(&resource))
            .unwrap();
        tasks_sync::queue_remote_summary(
            &mut store,
            &bob,
            &remote,
            &resource.url,
            &resource.etag,
            None,
            "پروژه Draft",
        )
        .unwrap();
        let (hits, truncated) = search_cached_tasks(&store, "پروژه", None).unwrap();
        assert!(!truncated);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].page, 1);
        assert!(hits[0].label.contains("alice"));
        assert!(hits[1].label.contains("bob"));
        assert!(hits[1].label.contains("Draft"));
        assert_eq!(
            search_cached_tasks(&store, "NOTES", None).unwrap().0.len(),
            1
        );
    }

    #[test]
    fn remote_due_date_draft_remains_visible_if_server_item_disappears() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let resource = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        tasks_sync::queue_remote_due_date(
            &mut store,
            &account,
            &list,
            &resource.url,
            &resource.etag,
            None,
            Some("2026-12-31"),
        )
        .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(
            editable_due_date(&view.tasks[0].todo).as_deref(),
            Some("2026-12-31")
        );
        assert_eq!(view.tasks[0].due_date_revision, Some(1));
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert!(view.tasks[0].unavailable);
        assert_eq!(
            editable_due_date(&view.tasks[0].todo).as_deref(),
            Some("2026-12-31")
        );
    }

    #[test]
    fn remote_description_draft_survives_missing_server_item() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let resource = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        tasks_sync::queue_remote_description(
            &mut store,
            &account,
            &list,
            &resource.url,
            &resource.etag,
            None,
            "کار\nnotes",
        )
        .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(
            view.tasks[0].todo.description.as_deref(),
            Some("کار\nnotes")
        );
        assert_eq!(view.tasks[0].description_revision, Some(1));
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert!(view.tasks[0].unavailable);
        assert_eq!(
            view.tasks[0].todo.description.as_deref(),
            Some("کار\nnotes")
        );
    }

    #[test]
    fn reminder_preflight_suppresses_and_clears_remotely_completed_task() {
        use chrono::TimeZone;
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let task = store.create_task(&list, "Task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let timestamp = chrono::Utc
            .with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
            .unwrap();
        let attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, timestamp)
                .unwrap();
        store.begin_upload(&account, &operation).unwrap();
        store
            .acknowledge_created_upload(&account, &operation, "\"v1\"")
            .unwrap();
        let ready = inspect_due_reminders(&store, 100).unwrap();
        assert_eq!(ready.len(), 1);
        assert!(!ready[0].2);
        assert_eq!(ready[0].0.list_title, "Tasks");
        assert_eq!(ready[0].3, "Task");
        let renamed =
            tasks_ical::replace_master_summary(&attempt.body, "Renamed elsewhere").unwrap();
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    url: attempt.resource_url.clone(),
                    etag: "\"v2\"".into(),
                    icalendar: renamed.clone(),
                }],
            )
            .unwrap();
        let renamed_due = inspect_due_reminders(&store, 100).unwrap();
        assert_eq!(renamed_due[0].3, "Renamed elsewhere");
        tasks_sync::queue_remote_summary(
            &mut store,
            &account,
            &list,
            &attempt.resource_url,
            "\"v2\"",
            None,
            "Offline edit",
        )
        .unwrap();
        assert_eq!(
            inspect_due_reminders(&store, 100).unwrap()[0].3,
            "Offline edit"
        );
        let completed = tasks_ical::replace_master_completion(&renamed, Some(timestamp)).unwrap();
        store
            .record_remote_inventory(
                &account,
                &list,
                &[tasks_core::RemoteResource {
                    url: attempt.resource_url,
                    etag: "\"v3\"".into(),
                    icalendar: completed,
                }],
            )
            .unwrap();
        let due = inspect_due_reminders(&store, 100).unwrap();
        assert!(due[0].2);
        assert!(
            !store
                .claim_local_reminder(&ready[0].0, 100, ready[0].1.as_deref())
                .unwrap()
        );
        assert!(
            store
                .clear_completed_local_reminder(&due[0].0, due[0].1.as_deref().unwrap())
                .unwrap()
        );
        assert!(store.due_local_reminders(100).unwrap().is_empty());
    }

    #[test]
    fn uploaded_local_task_reminder_can_be_updated_and_cleared() {
        use chrono::TimeZone;
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        let task = store.create_task(&list, "Task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let timestamp = chrono::Utc
            .with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
            .unwrap();
        let attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, timestamp)
                .unwrap();
        let uid = tasks_ical::parse_resource(&attempt.body).unwrap()[0]
            .uid
            .clone();
        store.begin_upload(&account, &operation).unwrap();
        store
            .acknowledge_created_upload(&account, &operation, "\"v1\"")
            .unwrap();
        assert_eq!(
            store
                .linked_local_reminder(&list, &attempt.resource_url, &uid)
                .unwrap()
                .unwrap()
                .1,
            Some(100)
        );
        assert!(store.check_account_removal(&account).is_err());
        assert!(
            tasks_sync::set_linked_remote_reminder(
                &mut store,
                &account,
                &list,
                &attempt.resource_url,
                "\"v1\"",
                &uid,
                None,
                None
            )
            .is_err()
        );
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &list,
            &attempt.resource_url,
            "\"v1\"",
            &uid,
            Some(100),
            Some(200),
        )
        .unwrap();
        tasks_sync::set_linked_remote_reminder(
            &mut store,
            &account,
            &list,
            &attempt.resource_url,
            "\"v1\"",
            &uid,
            Some(200),
            None,
        )
        .unwrap();
        assert!(store.check_account_removal(&account).is_ok());
        store.remove_clean_account(&account).unwrap();
    }

    #[test]
    fn missing_remote_tasks_do_not_starve_later_local_reminders() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let remote = store
            .register_remote_list(&account, "https://example.test/tasks/", "Remote")
            .unwrap();
        store
            .record_remote_inventory(&account, &remote, &[])
            .unwrap();
        for index in 0..100 {
            let task = store
                .create_task(&remote, &format!("Remote {index}"))
                .unwrap();
            store.set_local_reminder(&task, None, Some(1)).unwrap();
            let operation = store
                .pending_mutations(&account)
                .unwrap()
                .into_iter()
                .find(|q| q.entity_id == task)
                .unwrap()
                .id;
            store
                .prepare_task_creation(
                    &account,
                    &operation,
                    &format!("https://example.test/tasks/{index}.ics"),
                    b"payload",
                )
                .unwrap();
            store.begin_upload(&account, &operation).unwrap();
            store
                .acknowledge_created_upload(&account, &operation, "\"v1\"")
                .unwrap();
        }
        store
            .record_remote_inventory(&account, &remote, &[])
            .unwrap();
        let local = store.create_list(&account, "Local").unwrap();
        let task = store.create_task(&local, "Later local").unwrap();
        store.set_local_reminder(&task, None, Some(2)).unwrap();
        let ready = inspect_due_reminders(&store, 2).unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].0.task_id, task);
    }

    #[test]
    fn remote_due_date_editor_retains_invalid_input_and_persists_saved_draft() {
        let dir = tempfile::tempdir().unwrap();
        let (account, list);
        {
            let mut state = Prototype::load(Some(dir.path().to_owned()));
            let store = state.store.as_mut().unwrap();
            account = store
                .create_account("https://example.test/", "alice")
                .unwrap();
            list = store
                .register_discovered_lists(
                    &account,
                    &[(
                        "https://example.test/tasks/",
                        "Tasks",
                        Some(true),
                        Some(true),
                    )],
                )
                .unwrap()
                .remove(0);
            let resource = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
            store
                .record_remote_inventory(&account, &list, &[resource])
                .unwrap();
            state.lists = store.lists(&account).unwrap();
            state.filter = TaskFilter::All;
            state.selected_list = Some(list.clone());
            state.selected_remote = remote_view(store, &list).unwrap().tasks.into_iter().next();
            state.editing_due = true;
            assert!(!state.can_change_selection());
            state.set_remote_due_date("2026-02-29");
            assert!(state.editing_due);
            assert!(state.error.is_some());
            assert_eq!(state.pending, 0);
            state.set_remote_due_date("2028-02-29");
            assert!(!state.editing_due && !state.editing_description && !state.editing_reminder);
            assert_eq!(state.pending, 1);
            assert_eq!(
                editable_due_date(&state.remote_views[&list].tasks[0].todo).as_deref(),
                Some("2028-02-29")
            );
        }
        let state = Prototype::load(Some(dir.path().to_owned()));
        let draft = state
            .store
            .as_ref()
            .unwrap()
            .remote_due_date_drafts(&list)
            .unwrap()
            .remove(0);
        assert_eq!(draft.due_date.as_deref(), Some("2028-02-29"));
        assert!(
            state
                .store
                .as_ref()
                .unwrap()
                .has_actionable_changes(&account, &list)
                .unwrap()
        );
    }

    #[test]
    fn lock_probe_child() {
        if let Some(path) = std::env::var_os("NEXTCLOUD_TASKS_LOCK_TEST_DIR") {
            assert!(lock_data_dir(Path::new(&path)).is_err());
        }
    }

    #[test]
    fn startup_recovers_only_after_exclusive_lock_and_worker_lease_release() {
        let dir = tempfile::tempdir().unwrap();
        let (account, operation) = {
            let mut store = Store::open(dir.path().join("tasks.sqlite3")).unwrap();
            let account = store
                .create_account("https://example.test/", "alice")
                .unwrap();
            let list = store
                .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
                .unwrap();
            store.create_task(&list, "Pending").unwrap();
            let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
            store
                .prepare_task_creation(
                    &account,
                    &operation,
                    "https://example.test/tasks/a.ics",
                    b"payload",
                )
                .unwrap();
            store.begin_upload(&account, &operation).unwrap();
            (account, operation)
        };
        let mut first = Prototype::load(Some(dir.path().to_owned()));
        assert_eq!(
            first
                .store
                .as_ref()
                .unwrap()
                .upload_attempt(&account, &operation)
                .unwrap()
                .state,
            "unknown"
        );
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::lock_probe_child"])
            .env("NEXTCLOUD_TASKS_LOCK_TEST_DIR", dir.path())
            .status()
            .unwrap();
        assert!(child.success());
        let second_operation = {
            let store = first.store.as_mut().unwrap();
            let list = store.lists(&account).unwrap()[0].id.clone();
            store.create_task(&list, "Another task").unwrap();
            let operation = store
                .pending_mutations(&account)
                .unwrap()
                .last()
                .unwrap()
                .id
                .clone();
            store
                .prepare_task_creation(
                    &account,
                    &operation,
                    "https://example.test/tasks/b.ics",
                    b"second",
                )
                .unwrap();
            store.begin_upload(&account, &operation).unwrap();
            operation
        };
        assert!(Prototype::load(Some(dir.path().to_owned())).store.is_none());
        assert_eq!(
            first
                .store
                .as_ref()
                .unwrap()
                .upload_attempt(&account, &second_operation)
                .unwrap()
                .state,
            "in_flight"
        );
        let lease = first.data_lock.as_ref().unwrap().clone();
        drop(first);
        assert!(Prototype::load(Some(dir.path().to_owned())).store.is_none());
        drop(lease);
        let reopened = Prototype::load(Some(dir.path().to_owned()));
        assert_eq!(
            reopened
                .store
                .as_ref()
                .unwrap()
                .upload_attempt(&account, &operation)
                .unwrap()
                .state,
            "unknown"
        );
        assert_eq!(
            reopened
                .store
                .as_ref()
                .unwrap()
                .upload_attempt(&account, &second_operation)
                .unwrap()
                .state,
            "unknown"
        );
    }

    #[test]
    fn remote_view_retains_unreadable_resources_and_projects_valid_tasks() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        let resources = [
            tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "v1".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Hello\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() },
            tasks_core::RemoteResource { url: "https://example.test/tasks/b.ics".into(), etag: "v1".into(), icalendar: b"unreadable".to_vec() },
        ];
        store
            .record_remote_resources(&account, &list, &resources)
            .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks.len(), 1);
        assert_eq!(view.tasks[0].todo.summary.as_deref(), Some("Hello"));
        assert_eq!(view.unreadable, 1);
        assert_eq!(store.current_remote_resources(&list).unwrap(), resources);
    }

    #[test]
    fn large_cached_list_saves_only_the_selected_task() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("offline.db");
        let mut db = Store::open(&path).unwrap();
        let store = &mut db;
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let remote=tasks_core::RemoteResource{
            url:"https://example.test/tasks/a.ics".into(),etag:"\"v1\"".into(),
            icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Remote\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec()
        };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&remote))
            .unwrap();

        let resources=(0..1000).map(|i|tasks_core::RemoteResource{
            url:format!("https://example.test/tasks/{i}.ics"),
            etag:format!("\"v{i}\""),
            icalendar:format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{i}\r\nSUMMARY:Task {i}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n").into_bytes()
        }).collect::<Vec<_>>();
        store
            .record_remote_inventory(&account, &list, &resources)
            .unwrap();
        let target = &resources[900];
        let now = std::time::Instant::now();
        for filter in [TaskFilter::Doing, TaskFilter::Done, TaskFilter::Doing] {
            tasks_sync::queue_property(
                store,
                tasks_sync::ObservedTask {
                    account_id: &account,
                    list_id: &list,
                    resource_url: &target.url,
                    expected_etag: &target.etag,
                },
                tasks_sync::PropertyChange::Status(filter),
            )
            .unwrap();
            let pending = store.property_draft(&list, &target.url).unwrap().unwrap();
            assert_eq!(
                tasks_ical::parse_resource(&pending.body).unwrap()[0]
                    .status
                    .as_deref(),
                Some(filter.wire())
            );
        }
        eprintln!(
            "Three rapid status saves and reads in a 1,000-task cache: {:?}",
            now.elapsed()
        );
        assert_eq!(store.pending_count().unwrap(), 1);
        let view = remote_view(store, &list).unwrap();
        assert_eq!(view.indices(TaskFilter::Doing).len(), 1);
        assert_eq!(view.indices(TaskFilter::Planned).len(), 999);
        assert_eq!(
            store
                .observed_resource(&list, &target.url)
                .unwrap()
                .as_ref(),
            Some(target)
        );
    }

    #[test]
    fn offline_edits_survive_restart_and_an_older_upload_cannot_clear_a_newer_edit() {
        use TaskFilter::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("offline.db");
        let mut db = Store::open(&path).unwrap();
        let store = &mut db;
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let remote=tasks_core::RemoteResource{
            url:"https://example.test/tasks/a.ics".into(),etag:"\"v1\"".into(),
            icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Remote\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec()
        };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&remote))
            .unwrap();

        let queue = |store: &mut Store, filter: TaskFilter| {
            tasks_sync::queue_property(
                store,
                tasks_sync::ObservedTask {
                    account_id: &account,
                    list_id: &list,
                    resource_url: &remote.url,
                    expected_etag: &remote.etag,
                },
                tasks_sync::PropertyChange::Status(filter),
            )
            .unwrap();
        };
        let start = std::time::Instant::now();
        queue(store, Doing);
        let view = remote_view(store, &list).unwrap();
        eprintln!("Offline status save and card reload: {:?}", start.elapsed());
        assert_eq!(view.indices(Doing), &[0]);
        assert!(view.indices(Planned).is_empty());
        assert_eq!(
            cards::cloud_state(&view.tasks[0], &view, Some(false), false),
            "Cloud · Edits pending"
        );
        assert!(store.check_account_removal(&account).is_err());
        assert!(store.has_actionable_changes(&account, &list).unwrap());
        let first = store.property_drafts(&list).unwrap().remove(0);
        assert!(store.begin_property_upload(&first).unwrap());
        queue(store, Done);
        drop(db);
        let mut db = Store::open(&path).unwrap();
        let store = &mut db;
        assert_eq!(store.pending_count().unwrap(), 1);
        assert_eq!(remote_view(store, &list).unwrap().indices(Done), &[0]);
        let uploaded = tasks_core::RemoteResource {
            url: remote.url.clone(),
            etag: "v2".into(),
            icalendar: first.body.clone(),
        };
        store
            .record_remote_resources(&account, &list, std::slice::from_ref(&uploaded))
            .unwrap();
        store.confirm_property(&first, &uploaded).unwrap();
        let next = store.property_drafts(&list).unwrap().remove(0);
        assert_eq!(next.base, uploaded);
        assert!(next.sent.is_none());
        assert_eq!(remote_view(store, &list).unwrap().indices(Done), &[0]);
        assert!(!store.begin_property_upload(&first).unwrap());
        store.block_property(&next).unwrap();
        assert!(!store.has_actionable_changes(&account, &list).unwrap());
        assert_eq!(remote_view(store, &list).unwrap().indices(Done), &[0]);
        store.discard_blocked_property(&next.revision).unwrap();
        assert_eq!(remote_view(store, &list).unwrap().indices(Doing), &[0]);
        assert_eq!(store.pending_count().unwrap(), 0);
    }

    #[test]
    fn custom_status_counts_include_unsent_and_remote_tasks_once() {
        use TaskFilter::*;
        let dir = tempfile::tempdir().unwrap();
        let mut state = Prototype::load(Some(dir.path().into()));
        let store = state.store.as_mut().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let remote=tasks_core::RemoteResource{
            url:"https://example.test/tasks/a.ics".into(),etag:"\"v1\"".into(),
            icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Remote\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec()
        };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&remote))
            .unwrap();
        store.save_status(None, "Waiting").unwrap();
        let custom = store.status_definitions().unwrap().last().unwrap().filter;
        store.set_custom_status(&list, "one", custom).unwrap();
        let draft = store.create_task(&list, "Draft").unwrap();
        let details = store.task_details(&draft).unwrap();
        store
            .set_local_task_status(&draft, &details, custom)
            .unwrap();
        state.lists = store.lists(&account).unwrap();
        state.selected_list = Some(list.clone());
        state
            .remote_views
            .insert(list.clone(), remote_view(store, &list).unwrap());
        state.reload_statuses();
        state.change_filter(custom);
        assert_eq!(state.tasks.len(), 1);
        assert_eq!(state.tasks[0].workflow_status, custom);
        let view = &state.remote_views[&list];
        assert_eq!(view.indices(custom), [0]);
        assert_eq!(state.filter_count(Some(view), All), 2);
        assert_eq!(state.filter_count(Some(view), custom), 2);
        assert_eq!(state.filter_count(Some(view), Planned), 0);
        state
            .store
            .as_mut()
            .unwrap()
            .save_status(Some(custom), "Blocked")
            .unwrap();
        state.reload_statuses();
        assert_eq!(state.status_name(custom), "Blocked");
        assert_eq!(state.filter, custom);
        let store = state.store.as_mut().unwrap();
        tasks_sync::queue_remote_completion(
            store,
            &account,
            &list,
            &remote.url,
            &remote.etag,
            None,
            Some(chrono::Utc::now()),
        )
        .unwrap();
        let view = remote_view(store, &list).unwrap();
        assert_eq!(view.indices(Done), [0]);
        assert!(view.indices(custom).is_empty());
        assert!(!store.custom_statuses(&list).unwrap().contains_key("one"));
        state.remote_views.insert(list.clone(), view);
        store.remove_status(custom).unwrap();
        state.reload_statuses();
        assert_eq!(state.filter, All);
        let view = &state.remote_views[&list];
        assert_eq!(state.filter_count(Some(view), Planned), 1);
        assert_eq!(state.filter_count(Some(view), Done), 1);
        assert_eq!(state.filter_count(Some(view), custom), 0);
    }

    #[test]
    fn remote_view_preserves_priority_draft_if_resource_disappears() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let original = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nPRIORITY:4\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        tasks_sync::queue_remote_priority(
            &mut store,
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            1,
        )
        .unwrap();
        assert!(store.has_actionable_changes(&account, &list).unwrap());
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks[0].todo.priority.as_ref().unwrap().value, "1");
        assert_eq!(view.tasks[0].priority_revision, Some(1));
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks.len(), 1);
        assert!(view.tasks[0].unavailable);
        assert_eq!(view.tasks[0].todo.priority.as_ref().unwrap().value, "1");
    }

    #[test]
    fn remote_view_keeps_local_draft_if_resource_disappears_or_changes_identity() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let original = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "v1".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Original\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        tasks_sync::queue_remote_summary(
            &mut store,
            &account,
            &list,
            &original.url,
            "v1",
            None,
            "Local draft",
        )
        .unwrap();
        tasks_sync::queue_remote_completion(
            &mut store,
            &account,
            &list,
            &original.url,
            "v1",
            None,
            Some(chrono::Utc::now()),
        )
        .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks[0].todo.summary.as_deref(), Some("Local draft"));
        assert_eq!(view.tasks[0].todo.status.as_deref(), Some("COMPLETED"));
        assert_eq!(view.indices(TaskFilter::Done), [0]);
        assert!(view.indices(TaskFilter::Doing).is_empty());
        assert!(!view.tasks[0].unavailable);
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks.len(), 1);
        assert!(view.tasks[0].unavailable);
        assert_eq!(view.tasks[0].todo.summary.as_deref(), Some("Local draft"));
        assert_eq!(view.tasks[0].todo.status.as_deref(), Some("COMPLETED"));
        let replaced = tasks_core::RemoteResource {
            etag: "v2".into(),
            icalendar: String::from_utf8(original.icalendar.clone())
                .unwrap()
                .replace("UID:one", "UID:other")
                .into_bytes(),
            ..original
        };
        store
            .record_remote_inventory(&account, &list, &[replaced])
            .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks.len(), 2);
        assert!(view.tasks.iter().any(|task| task.unavailable && task.todo.summary.as_deref() == Some("Local draft")));
        assert!(
            view.tasks
                .iter()
                .any(|task| !task.unavailable && task.todo.uid == "other")
        );
    }

    #[test]
    fn remote_view_exposes_title_conflict_for_review() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let original = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"old\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        tasks_sync::queue_remote_summary(
            &mut store,
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            "local",
        )
        .unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let remote = tasks_core::RemoteResource {
            etag: "\"new\"".into(),
            icalendar: String::from_utf8(original.icalendar.clone())
                .unwrap()
                .replace("SUMMARY:base", "SUMMARY:server")
                .into_bytes(),
            ..original.clone()
        };
        let local = tasks_ical::replace_master_summary(&original.icalendar, "local").unwrap();
        store
            .record_summary_conflict(&account, &operation, 1, &local, &remote)
            .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks[0].todo.summary.as_deref(), Some("local"));
        assert_eq!(
            view.tasks[0].conflict.as_ref().unwrap().remote_body,
            remote.icalendar
        );
    }

    #[test]
    fn remote_view_exposes_completion_conflict_for_review() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let original = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"old\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        let time = chrono::Utc::now();
        tasks_sync::queue_remote_completion(
            &mut store,
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            Some(time),
        )
        .unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let remote = tasks_core::RemoteResource {
            etag: "\"new\"".into(),
            icalendar: String::from_utf8(original.icalendar.clone())
                .unwrap()
                .replace(
                    "SUMMARY:base",
                    "SUMMARY:base\r\nSTATUS:IN-PROCESS\r\nPERCENT-COMPLETE:40",
                )
                .into_bytes(),
            ..original.clone()
        };
        let local = tasks_ical::replace_master_completion(&original.icalendar, Some(time)).unwrap();
        store
            .record_completion_conflict(&account, &operation, 1, &local, &remote)
            .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks[0].todo.status.as_deref(), Some("COMPLETED"));
        assert_eq!(
            view.tasks[0]
                .completion_conflict
                .as_ref()
                .unwrap()
                .remote_body,
            remote.icalendar
        );
    }

    #[test]
    fn remote_view_exposes_creation_conflict_for_local_task() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let task = store.create_task(&list, "Local task").unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        store
            .prepare_task_creation(
                &account,
                &operation,
                "https://example.test/tasks/a.ics",
                b"local",
            )
            .unwrap();
        store.begin_upload(&account, &operation).unwrap();
        store.mark_upload_unknown(&account, &operation).unwrap();
        let remote = tasks_core::RemoteResource {
            url: "https://example.test/tasks/a.ics".into(),
            etag: "\"server\"".into(),
            icalendar: b"remote".to_vec(),
        };
        store
            .record_creation_conflict(&account, &operation, &remote)
            .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(
            view.creation_conflicts.get(&task).unwrap().remote_body,
            b"remote"
        );
    }

    #[test]
    fn remote_view_retains_queued_deletion_when_server_item_disappears() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists_with_delete(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let item = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
            .unwrap();
        let id =
            tasks_sync::queue_remote_deletion(&mut store, &account, &list, &item.url, &item.etag)
                .unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks[0].deletion_id.as_deref(), Some(id.as_str()));
        store.prepare_remote_deletion(&account, &id).unwrap();
        store.begin_upload(&account, &id).unwrap();
        store.mark_upload_unknown(&account, &id).unwrap();
        store
            .record_deletion_observation(&account, &id, true)
            .unwrap();
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        let view = remote_view(&store, &list).unwrap();
        assert_eq!(view.tasks.len(), 1);
        assert!(view.tasks[0].unavailable);
        assert_eq!(view.tasks[0].deletion_id.as_deref(), Some(id.as_str()));
        assert_eq!(
            view.tasks[0].deletion_observation.as_ref().unwrap().status,
            "missing"
        );
    }

    #[test]
    fn sync_indicator_stays_active_until_all_remote_work_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = Prototype::load(Some(dir.path().into()));
        assert!(!state.sync_in_progress());
        state.discovery_in_progress = true;
        assert!(state.sync_in_progress());
        state.remote_loading.insert("inbox".into());
        state.discovery_in_progress = false;
        assert!(state.sync_in_progress());
        state.sync_loading.insert("work".into());
        state.remote_loading.clear();
        assert!(state.sync_in_progress());
        state.sync_loading.clear();
        assert!(!state.sync_in_progress());
    }

    #[test]
    fn page_navigation_reads_bounded_local_tasks() {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store.create_list(&account, "Tasks").unwrap();
        for index in 0..32 {
            store.create_task(&list, &format!("Task {index}")).unwrap();
        }
        let lists = store.lists(&account).unwrap();
        let mut state = Prototype {
            picker: None,
            returning_to_date: None,
            filter: TaskFilter::All,
            badges: Default::default(),
            local_counts: HashMap::new(),
            statuses: StatusDefinition::defaults(),
            status_editor: Default::default(),
            startup: Default::default(),
            updates: Default::default(),
            runtime: Default::default(),
            screen: Screen::Tasks,
            sidebar_hidden: false,
            store: Some(store),
            accounts: Vec::new(),
            lists,
            selected_list: Some(list),
            selected_task: None,
            tasks: Vec::new(),
            page: 0,
            has_next: false,
            pending: 0,
            error: None,
            preferences: Default::default(),
            bulk: None,
            editor: Default::default(),
            sorting: Default::default(),
            subtask_input: None,
            task_input: None,
            recurrence_date_input: None,
            recurrence_count_input: None,
            recurrence_form_list: None,
            frequency: "DAILY",
            search_input: None,
            collection: None,
            search_results: None,
            search_truncated: false,
            search_loading: false,
            search_generation: 0,
            list_input: None,
            sharing: None,
            server_input: None,
            manual_inputs: None,
            remote_input: None,
            due_input: None,
            description_input: None,
            reminder_input: None,
            database_path: None,
            data_lock: None,
            login_status: None,
            adding_account: false,
            login_in_progress: false,
            discovery_in_progress: false,
            removal_confirmation: None,
            removing_account: None,
            reminder_clear_confirmation: None,
            remote_views: HashMap::new(),
            view_generation: HashMap::new(),
            remote_loading: HashSet::new(),
            sync_loading: HashSet::new(),
            list_attempts: HashMap::new(),
            list_review: None,
            sync_status: HashMap::new(),
            selected_remote: None,
            editing_remote: false,
            editing_due: false,
            editing_description: false,
            editing_reminder: false,
            reminder_edit_expected: None,
            reminders_loading: false,
            notification_status: None,
            confirm_remote_delete: false,
            scheduler: Scheduler::default(),
        };
        state.load_page(0);
        assert_eq!(state.tasks.len(), 30);
        assert!(state.has_next);
        state.selected_task = Some(state.tasks[0].clone());
        state.load_page(1);
        assert_eq!(state.tasks.len(), 2);
        assert_eq!(state.tasks[0].title, "Task 30");
        assert!(!state.has_next);
        assert!(state.selected_task.is_none());
        state.selected_task = Some(state.tasks[0].clone());
        state.confirm_remote_delete = true;
        state.toggle_selected_completion();
        assert!(!state.confirm_remote_delete);
        assert!(state.selected_task.as_ref().unwrap().completed);
        assert_eq!(state.pending, 34);
        state.toggle_selected_completion();
        assert!(!state.selected_task.as_ref().unwrap().completed);
        assert_eq!(state.pending, 35);
        state.change_filter(TaskFilter::Planned);
        assert_eq!(state.page, 0);
        assert_eq!(state.local_counts[&TaskFilter::All], 32);
        assert_eq!(state.local_counts[&TaskFilter::Planned], 32);
        assert_eq!(
            state
                .local_counts
                .get(&TaskFilter::Doing)
                .copied()
                .unwrap_or_default(),
            0
        );
        state.load_page(1);
        state.selected_task = Some(state.tasks[0].clone());
        state.editing_due = true;
        state.change_filter(TaskFilter::Done);
        assert_eq!(state.filter, TaskFilter::Planned);
        assert_eq!(state.page, 1);
        state.editing_due = false;
        state.change_filter(TaskFilter::Done);
        assert!(state.tasks.is_empty());
        assert!(state.selected_task.is_none());
        state.change_filter(TaskFilter::All);
        assert!(!state.create_local_task("   "));
        assert_eq!(state.pending, 35);
        state.recurrence_form_list = state.selected_list.clone();
        assert!(!state.create_local_task("Must not create ordinary task"));
        assert_eq!(state.pending, 35);
        state.recurrence_form_list = None;
        assert!(state.create_local_task("کار تازه"));
        assert_eq!(state.pending, 36);
        assert_eq!(state.tasks.last().unwrap().title, "کار تازه");
        state.selected_task = state.tasks.last().cloned();
        state.editing_due = true;
        assert!(!state.can_change_selection());
        state.save_local_due_date("2026-02-29");
        assert!(state.editing_due);
        assert_eq!(state.pending, 36);
        assert!(state.selected_task.as_ref().unwrap().due_date.is_none());
        state.save_local_due_date("2028-02-29");
        assert!(!state.editing_due && !state.editing_description && !state.editing_reminder);
        assert_eq!(
            state.selected_task.as_ref().unwrap().due_date.as_deref(),
            Some("2028-02-29")
        );
        assert_eq!(state.pending, 37);
        state.editing_reminder = true;
        assert!(!state.can_change_selection());
        state.save_local_reminder("2026-02-29 12:00");
        assert!(state.editing_reminder);
        assert!(
            state
                .selected_task
                .as_ref()
                .unwrap()
                .local_reminder_at
                .is_none()
        );
        state.save_local_reminder("2028-02-29 12:00");
        assert!(!state.editing_reminder);
        assert!(
            state
                .selected_task
                .as_ref()
                .unwrap()
                .local_reminder_at
                .is_some()
        );
    }
}

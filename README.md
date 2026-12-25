# NextTasks

A desktop client for [Nextcloud Tasks](https://github.com/nextcloud/tasks). It keeps a local copy of your lists so you can read tasks and queue changes while offline. This is an independent project.

![Personal list with a planned lunch, a subtask and a reminder](docs/screenshots/tasks-overview.png)

## Install

Download a package and its SHA-256 checksum from [Releases](https://github.com/ymg2006/nextcloud-tasks-desktop/releases).

| System | Package |
| --- | --- |
| Windows x64 | Run the MSI installer. |
| Debian or Ubuntu amd64 | Install the downloaded package with `sudo apt install ./nextcloud-tasks-desktop_*_amd64.deb`. |
| macOS | Unzip the ARM64 build for Apple silicon or the X64 build for Intel. Move Nextcloud Tasks to Applications. |

The Windows installer is unsigned and the macOS app has no Apple notarization. Try a test list before using the client for important tasks.

## Windows system tray

In **Settings → System tray**, turn on **Minimize to tray**, **Close to tray**, or both. Both options start off. Sync and reminders continue while the window is hidden.

Click the tray icon to restore the window. Right-click it to add a task to the selected writable list, open Settings, hide the window, or quit the app.

## Connect a server

Open **Connection** and enter your Nextcloud HTTPS address, including any path after the hostname. Choose **Sign in with browser** and approve access in Nextcloud. If you connect manually, use an app password. Credentials go into Windows Credential Manager, macOS Keychain or Linux Secret Service.

Select a list and type a title in **Add a task**. Press Enter to save it. **Add multiple** takes one title per line. Drag a task onto another task to make it a subtask.

## Task statuses and filters

Open a task and choose **Status** in **Task details**. New tasks start in **Planned**. Choose **Doing** when you start work, **Done** when you finish, or **Cancelled** if you drop the task. Changing a date leaves its status alone.

Each status has a filter above the list. Its count covers every page, including tasks waiting to upload. **All** shows the whole list. The sidebar counts open tasks across lists. **Closed tasks** includes both done and cancelled tasks.

### Customize your statuses

In **Settings → Task statuses**, enter a name such as *Waiting for review* and press Enter or select **Add status**. Use **Rename** and the arrow buttons to change names and order. The same names appear on task cards, in the status picker, and above the list.

You can rename and reorder the four built-in statuses. They correspond to Nextcloud’s not started, in progress, completed, and cancelled states. Custom statuses use Nextcloud’s not started state. Custom assignments, names, and order stay on this device. Removing a custom status moves its tasks to the built-in Planned status, even if you renamed it.

For a task already on Nextcloud, changing its underlying status requires a connection and write access. Finish syncing pending completion changes first.

## Where is my task?

Check the label below the title or in **Task details**.

| Label | Meaning |
| --- | --- |
| Local | The task belongs to a list stored on this device. |
| Local · Pending upload | The server has yet to confirm creation. |
| Cloud · Synced | The task matches the last server copy known to the app. |
| Cloud · Cached | A refresh is in progress or the app could not confirm the latest version. |
| Cloud · Edits pending | The device has changes that still need to reach Nextcloud. |

A conflict means the server and local versions need review. If the connection drops during a save, refresh the list before trying again. Some changes, including moves and edits under **More properties**, need a live connection.

## Dates and reminders

Select a task, open **Choose due date**, pick a day, and select **Save due date**. To get a notification, choose **Set local reminder**, pick a date, check the time and save. Local reminders work while the app is running. Setting a due date alone won’t send a notification.

![Choosing a reminder date for a task](docs/screenshots/tasks-reminder.png)

**Today** includes overdue work. **Next 7 days** checks both start and due dates across cached lists. Search for `#work, #urgent` to find tasks with both tags. Under **Settings** you can hide collections and choose which list opens at startup.

## Development

The client uses Rust, GPUI, SQLite and CalDAV. Use the pinned Rust toolchain and run `cargo test --workspace --locked` from the repository root. The [release workflow](.github/workflows/ci.yml) checks a version tag against the app manifest, runs the test suite and builds all four packages before publishing.

## License

The [license](LICENSE) is based on MIT with restrictions on hosted services and AI use. You can connect the client to a hosted Nextcloud account or your own server. Third-party components retain their own licenses.

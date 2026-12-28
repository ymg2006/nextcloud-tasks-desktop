# NextTasks

A desktop client for [Nextcloud Tasks](https://github.com/nextcloud/tasks). It keeps a local copy of your lists so you can read tasks and queue changes while offline. This is an independent project.

![Personal list with a planned lunch, a subtask and a reminder](docs/screenshots/tasks-overview.png)

## Install or update

Open **Settings → Updates** to see your installed version. Choose **Check for updates** to check the latest stable GitHub release. Select **Download update** to verify the installer against the release’s SHA-256 checksum, then **Quit and install** to open the system installer. Reopen NextTasks after installation. Checks run only when requested.

For manual installation, download the newer package for your system and its SHA-256 checksum from [Releases](https://github.com/ymg2006/nextcloud-tasks-desktop/releases). Quit the app first, including from the Windows tray. Install the update under the same user account to keep your data and preferences.

| System | Package |
| --- | --- |
| Windows x64 | Run the versioned MSI. It replaces the previous installation and keeps your startup and shortcut choices. |
| Debian or Ubuntu amd64 | Install the downloaded package with `sudo apt install ./nextcloud-tasks-desktop_*_amd64.deb`. |
| macOS | Run the ARM64 PKG for Apple silicon or the X64 PKG for Intel. It replaces **Nextcloud Tasks.app** in Applications. If you use the ZIP instead, replace the existing app in that folder. |

The Windows installer is unsigned and the macOS app has no Apple notarization. Try a test list before using the client for important tasks.

## Startup and sync

In **Settings → General**, turn on **Launch only one instance** to bring the existing window forward when you open NextTasks again. This also restores a window hidden in the Windows tray. The switch starts on. Turning it off disables forwarding. Only one process can edit a task database at a time. Use `--data-dir PATH` for a separate profile.

**Background sync and notifications** is off by default. Turn it on to start a per-user service that syncs your lists and checks local reminders after you quit NextTasks. It starts again when you sign in, even with **Start at login** off. While the app is open, it handles sync and reminders and the service waits. Turn the switch off to stop the service and remove its login entry. Profiles opened with a custom data directory skip login registration.

Choose **Sync every** to check connected lists every 1, 5, 15, 30 or 60 minutes. The default is one minute. Local reminders are checked separately every 20 seconds. Your computer needs to be awake and you need to be signed in. Allow desktop notifications and keep reminders enabled in NextTasks.

### Start at login

Open **Settings → General** and turn on **Start at login** to open NextTasks when you sign in. The switch is off on a fresh install. Turn it off to remove the login entry.

Windows uses the installer’s startup feature. Linux uses your desktop’s XDG autostart directory. macOS uses a LaunchAgent in your user Library. Install the app in its permanent location before enabling startup. If you move a portable copy, enable startup again from its new location.

## Signing out and reinstalling

Choose **Sign out… → Sign out and keep tasks** to remove the credential and hide that account’s tasks. Sign in again with the same server URL and username to restore cached lists, reminders and pending edits. **Sign out and delete local sync** clears the local cache only when there is no unsynced or local-only work. It leaves tasks on the server.

On Windows, **Settings → Keep settings after uninstall** is on by default. Turn it off before uninstalling to reset the default profile’s theme, tray options, navigation, instance preference and sync interval. Upgrades keep these preferences. The task database, notification settings and custom profiles are preserved in either case. Windows login entries are removed on uninstall.

## Windows system tray

In **Settings → System tray**, turn on **Minimize to tray**, **Close to tray**, or both. Both options start off. **Start minimized to tray** is on by default. Launch NextTasks again or click the icon to open the window. Sync and reminders continue while the window is hidden.

The tray icon shows a blue task list when connected and a grey one when disconnected, signed out or waiting for the first connection check. Rotating refresh arrows appear while lists and tasks sync. NextTasks checks the first signed-in account once a minute while the tray is active.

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

When you choose a status on a writable task, its card and filter counts update immediately. You can keep editing offline. NextTasks saves pending changes on this device and syncs them in the background.

## Where is my task?

Check the label below the title or in **Task details**.

| Label | Meaning |
| --- | --- |
| Local | The task belongs to a list stored on this device. |
| Local · Pending upload | The server has yet to confirm creation. |
| Cloud · Synced | The task matches the last server copy known to the app. |
| Cloud · Cached | A refresh is in progress or the app could not confirm the latest version. |
| Cloud · Edits pending | The device has changes that still need to reach Nextcloud. |
| Cloud · Move pending | The task appears in its destination list while NextTasks confirms the move. |
| Cloud · Edit needs review | The server copy changed or Nextcloud could not confirm the edit. |

Use **Sync pending** to try again after reconnecting. If a property edit needs review, copy any values you want to keep before choosing **Discard pending edit and refresh**. This loads the server version so you can reapply your changes.

## Dates and reminders

Select a task, open **Choose due date**, pick a day, and select **Save due date**. To get a notification, choose **Set local reminder**, pick a date, check the time and save. Local reminders work while NextTasks is running or **Background sync and notifications** is on. Setting a due date alone won’t send a notification.

![Choosing a reminder date for a task](docs/screenshots/tasks-reminder.png)

**Today** includes overdue work. **Next 7 days** checks both start and due dates across cached lists. Search for `#work, #urgent` to find tasks with both tags. Under **Settings** you can hide collections and choose which list opens at startup.

## Development

The client uses Rust, GPUI, SQLite and CalDAV. Use the pinned Rust toolchain and run `cargo test --workspace --locked` from the repository root. The [release workflow](.github/workflows/ci.yml) checks a version tag against the app manifest, runs the test suite and builds all four packages before publishing.

## License

The [license](LICENSE) is based on MIT with restrictions on hosted services and AI use. You can connect the client to a hosted Nextcloud account or your own server. Third-party components retain their own licenses.

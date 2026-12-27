# Changelog

## v0.1.15 · Offline tasks, app updates and Windows tray status

**Sign out and keep tasks** removes the saved credential and hides the account’s local data. Sign back in with the same server URL and username to resume syncing cached tasks, pending edits and reminders. Existing accounts keep their IDs. **Sign out and delete local sync** clears the cache only when no unsynced or local-only work remains. This release cannot recover data deleted by earlier versions.

### Updates

- Open **Settings → Updates** to see your installed version, check GitHub for a newer stable release and read the release notes.
- Choose **Download update** to get the installer for your platform. NextTasks checks its SHA-256 checksum against the release and checks it again before **Quit and install** opens the system installer. Reopen NextTasks after installation.
- Upgrading from an earlier version? Quit NextTasks, including from the Windows tray, and install the package from this release. The in-app updater is available starting with v0.1.15.

### Windows

- **Start minimized to tray** is on by default. Click the tray icon or launch NextTasks again to show the window. Turn this option off in **Settings → System tray** to start with the window open.
- A green check shows that the first signed-in account passed its latest connection check. A red cross means the check failed or no account is signed in. NextTasks checks once a minute.
- The MSI now accepts a rebuilt package with the same version while still blocking downgrades.
- **Keep settings after uninstall** is on by default. Turn it off to reset the default profile’s theme, tray options, navigation, instance preference and sync interval on uninstall. Tasks and reminders remain on disk either way. Uninstalling removes Windows login entries.

[Installation guide](https://github.com/ymg2006/nextcloud-tasks-desktop/blob/v0.1.15/README.md#install-or-update) · [Earlier releases](https://github.com/ymg2006/nextcloud-tasks-desktop/releases/tag/v0.1.14) · [License](https://github.com/ymg2006/nextcloud-tasks-desktop/blob/v0.1.15/LICENSE)

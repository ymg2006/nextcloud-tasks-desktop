//! Per-user login registration. The operating system is the source of truth.
use std::{io, path::Path};

#[derive(Default)]
pub(super) struct Startup {
    pub enabled: bool,
    pub busy: bool,
    pub error: Option<String>,
}

impl Startup {
    pub fn refresh(&mut self) {
        if self.busy {
            return;
        }
        match enabled(false) {
            Ok(value) => {
                self.enabled = value;
                self.error = None;
            }
            Err(error) => self.error = Some(format!("Could not read login settings. {error}")),
        }
    }
}

impl super::Prototype {
    pub(super) fn toggle_startup(&mut self, cx: &mut gpui::Context<Self>) {
        if self.startup.busy || self.runtime.busy {
            return;
        }
        let desired = !self.startup.enabled;
        self.startup.busy = true;
        self.startup.error = None;
        cx.notify();
        let change = cx.background_executor().spawn(async move {
            configure(desired, false).and_then(|()| {
                if enabled(false)? == desired {
                    Ok(())
                } else {
                    Err(io::Error::other("The login entry did not change."))
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let result = change.await;
            let _ = this.update(cx, |state, cx| {
                state.startup.busy = false;
                state.startup.refresh();
                if let Err(error) = result {
                    state.startup.error = Some(format!("Could not change Start at login. {error}"));
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(windows)]
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
fn name(background: bool) -> &'static str {
    if background {
        "NextTasks Background Service"
    } else {
        "Nextcloud Tasks Desktop"
    }
}

#[cfg(windows)]
fn registered(background: bool) -> io::Result<Option<std::ffi::OsString>> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN)
        .and_then(|key| key.get_value(name(background)))
    {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
fn command(path: &Path, background: bool) -> std::ffi::OsString {
    let mut value = std::ffi::OsString::from("\"");
    value.push(path);
    value.push("\"");
    if background {
        value.push(" --background-service");
    }
    value
}

#[cfg(windows)]
pub(super) fn enabled(background: bool) -> io::Result<bool> {
    Ok(registered(background)?.as_ref() == Some(&command(&std::env::current_exe()?, background)))
}

#[cfg(windows)]
pub(super) fn configure(desired: bool, background: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::{Win32::System::ApplicationInstallationAndServicing::*, core::w};
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, KEY_SET_VALUE},
    };
    let exe = std::env::current_exe()?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let installer = user.open_subkey(r"Software\NextcloudTasksDesktop\Installer");
    if let Ok(key) = installer
        && let Ok(installed) = key.get_value::<std::ffi::OsString, _>("Executable")
        && Path::new(&installed) == exe
    {
        // Keep MSI feature state in sync so repair, upgrade and uninstall all
        // respect the current choice. This operation can take a few seconds.
        let code: std::ffi::OsString = key.get_value("ProductCode")?;
        let code: Vec<u16> = code.encode_wide().chain(Some(0)).collect();
        let state = if desired {
            INSTALLSTATE_LOCAL
        } else {
            INSTALLSTATE_ABSENT
        };
        let result = unsafe {
            let old = MsiSetInternalUI(INSTALLUILEVEL_NONE, std::ptr::null_mut());
            let result = MsiConfigureFeatureW(
                code.as_ptr(),
                if background {
                    w!("BackgroundFeature")
                } else {
                    w!("StartupFeature")
                },
                state,
            );
            MsiSetInternalUI(old, std::ptr::null_mut());
            result
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        return Ok(());
    }
    // A portable copy must not overwrite the installed application's entry.
    if registered(background)?.is_some_and(|value| value != command(&exe, background)) {
        return Err(io::Error::other(
            "Another copy of NextTasks is registered for login.",
        ));
    }
    if desired {
        user.create_subkey(RUN)?
            .0
            .set_value(name(background), &command(&exe, background))
    } else if enabled(background)? {
        user.open_subkey_with_flags(RUN, KEY_SET_VALUE)?
            .delete_value(name(background))
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn login_file(background: bool) -> io::Result<std::path::PathBuf> {
    let dirs =
        directories::BaseDirs::new().ok_or_else(|| io::Error::other("Missing home directory"))?;
    #[cfg(target_os = "macos")]
    {
        Ok(dirs.home_dir().join(if background {
            "Library/LaunchAgents/org.nextcloudtasks.background.plist"
        } else {
            "Library/LaunchAgents/org.nextcloudtasks.desktop.plist"
        }))
    }
    #[cfg(not(target_os = "macos"))]
    Ok(dirs.config_dir().join(if background {
        "autostart/org.nextcloudtasks.background.desktop"
    } else {
        "autostart/org.nextcloudtasks.desktop.desktop"
    }))
}

#[cfg(not(windows))]
pub(super) fn enabled(background: bool) -> io::Result<bool> {
    match std::fs::read_to_string(login_file(background)?) {
        Ok(actual) => Ok(actual == entry(&std::env::current_exe()?, background)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
pub(super) fn configure(desired: bool, background: bool) -> io::Result<()> {
    write_login(
        &login_file(background)?,
        &std::env::current_exe()?,
        desired,
        background,
    )
}

#[cfg(any(not(windows), test))]
fn write_login(path: &Path, exe: &Path, desired: bool, background: bool) -> io::Result<()> {
    if !desired {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    use std::io::Write;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing login directory"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(entry(exe, background)?.as_bytes())?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(any(not(windows), test))]
fn entry(exe: &Path, background: bool) -> io::Result<String> {
    let raw = exe
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| io::Error::other("Unsupported application path"))?;
    #[cfg(target_os = "macos")]
    {
        if raw.contains("/AppTranslocation/") {
            return Err(io::Error::other(
                "Move Nextcloud Tasks to Applications first.",
            ));
        }
        let escaped = raw
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let label = if background { "background" } else { "desktop" };
        let arg = if background {
            "<string>--background-service</string>"
        } else {
            ""
        };
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>Label</key><string>org.nextcloudtasks.{label}</string>
  <key>ProgramArguments</key><array><string>{escaped}</string>{arg}</array>
  <key>RunAtLoad</key><true/>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
</dict>
</plist>
"#
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Desktop Entry string escaping is applied before Exec tokenization.
        let mut escaped = String::new();
        for ch in raw.chars() {
            match ch {
                '%' => escaped.push_str("%%"),
                '\\' => escaped.push_str("\\\\\\\\"),
                '"' | '$' | '`' => {
                    escaped.push_str("\\\\");
                    escaped.push(ch);
                }
                _ => escaped.push(ch),
            }
        }
        let arg = if background {
            " --background-service"
        } else {
            ""
        };
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=NextTasks\nExec=\"{escaped}\"{arg}\nTerminal=false\n"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_entry_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("login/nexttasks");
        let exe = Path::new("/Apps/Next & Tasks/$example%/nexttasks");
        write_login(&path, exe, true, false).unwrap();
        write_login(&path, exe, true, false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        #[cfg(target_os = "macos")]
        {
            assert!(text.contains("Next &amp; Tasks"));
            assert!(
                std::process::Command::new("/usr/bin/plutil")
                    .arg("-lint")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        #[cfg(not(target_os = "macos"))]
        assert!(text.contains("Exec=\"/Apps/Next & Tasks/\\\\$example%%/nexttasks\""));
        assert!(entry(Path::new("/tmp/a\nb"), false).is_err());
        write_login(&path, exe, false, false).unwrap();
        write_login(&path, exe, false, false).unwrap();
        assert!(!path.exists());
        write_login(&path, exe, true, true).unwrap();
        assert!(
            std::fs::read_to_string(path)
                .unwrap()
                .contains("--background-service")
        );
    }
    #[cfg(windows)]
    #[test]
    fn quote_windows_command() {
        assert_eq!(
            command(Path::new("app.exe"), true),
            r#""app.exe" --background-service"#
        );
        assert_eq!(
            command(Path::new(r"C:\Program Files\Tasks.exe"), false),
            r#""C:\Program Files\Tasks.exe""#
        );
    }
}

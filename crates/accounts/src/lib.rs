//! Account setup coordination. Call blocking operations away from the UI thread.
use tasks_auth::{LoginFlow, Poll, ServerUrl};
use tasks_core::Store;
use thiserror::Error;
#[cfg(test)]
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Auth(#[from] tasks_auth::Error),
    #[error("could not save the account; its credential was removed: {0}")]
    Database(tasks_core::Error),
    #[error("could not read the existing account: {0}")]
    AccountRead(tasks_core::Error),
    #[error(
        "could not save the account and could not remove its credential; remove credential for account {account_id} from the system vault"
    )]
    Cleanup { account_id: String },
    #[error("the signed-in account does not match the existing server and user")]
    IdentityMismatch,
    #[error("This account is already connected. Choose Sign in again to reconnect.")]
    DuplicateAccount,
    #[error("the original account no longer exists or has changed")]
    AccountChanged,
    #[error("could not change the local sign-in state: {0}")]
    SignInState(tasks_core::Error),
    #[error("could not remove the account: {0}")]
    RemovalBlocked(tasks_core::Error),
    #[error(
        "the credential was removed, but local account data could not be removed; sign in again to restore access: {0}"
    )]
    RemovalAfterCredential(tasks_core::Error),
}

/// Leave the entire sync graph intact, including queued writes and local reminders.
pub fn sign_out(store: &mut Store, expected: &tasks_core::Account) -> Result<(), Error> {
    sign_out_with(store, expected, tasks_auth::delete_password)
}

fn sign_out_with(
    store: &mut Store,
    expected: &tasks_core::Account,
    delete: impl FnOnce(&str) -> Result<(), tasks_auth::Error>,
) -> Result<(), Error> {
    if !store
        .accounts()
        .map_err(Error::AccountRead)?
        .contains(expected)
    {
        return Err(Error::AccountChanged);
    }
    delete(&expected.id)?;
    store
        .set_signed_out(&expected.id, true)
        .map_err(Error::SignInState)
}

/// Delete the OS credential first; if local removal fails, metadata and offline
/// data remain available and the user can reauthenticate.
pub fn remove_account(store: &mut Store, expected: &tasks_core::Account) -> Result<(), Error> {
    remove_account_with(store, expected, tasks_auth::delete_password)
}

fn remove_account_with(
    store: &mut Store,
    expected: &tasks_core::Account,
    delete_credential: impl FnOnce(&str) -> Result<(), tasks_auth::Error>,
) -> Result<(), Error> {
    if !store
        .accounts()
        .map_err(Error::AccountRead)?
        .iter()
        .any(|account| account == expected)
    {
        return Err(Error::AccountChanged);
    }
    store
        .check_account_removal(&expected.id)
        .map_err(Error::RemovalBlocked)?;
    delete_credential(&expected.id)?;
    store
        .remove_clean_account(&expected.id)
        .map_err(Error::RemovalAfterCredential)
}

pub struct PendingAccount {
    flow: LoginFlow,
    existing: Option<tasks_core::Account>,
}

pub enum Progress {
    Pending,
    Added(String),
    Reauthenticated(String),
}

impl PendingAccount {
    pub fn start(url: &str, allow_http: bool) -> Result<Self, Error> {
        Ok(Self {
            flow: LoginFlow::start(ServerUrl::parse(url, allow_http)?)?,
            existing: None,
        })
    }

    pub fn reauthenticate(account: tasks_core::Account) -> Result<Self, Error> {
        Ok(Self {
            flow: LoginFlow::start(ServerUrl::parse(&account.server_url, false)?)?,
            existing: Some(account),
        })
    }

    pub fn browser_url(&self) -> &str {
        self.flow.browser_url()
    }

    pub fn poll(&mut self, store: &mut Store) -> Result<Progress, Error> {
        match self.flow.poll()? {
            Poll::Pending => Ok(Progress::Pending),
            Poll::Authorized(authorized) => {
                if let Some(expected) = &self.existing {
                    commit_reauthentication(
                        expected,
                        &authorized.account,
                        &store.accounts().map_err(Error::AccountRead)?,
                        &authorized.password,
                        tasks_auth::store_password,
                    )?;
                    Ok(Progress::Reauthenticated(expected.id.clone()))
                } else {
                    let id = save_new_account(
                        store,
                        &authorized.account.server,
                        &authorized.account.username,
                        &authorized.password,
                        tasks_auth::store_password,
                    )?;
                    Ok(Progress::Added(id))
                }
            }
        }
    }
}

fn validate_reauthentication(
    expected: &tasks_core::Account,
    received: &tasks_auth::Account,
    accounts: &[tasks_core::Account],
) -> Result<(), Error> {
    if !accounts.iter().any(|account| account == expected) {
        return Err(Error::AccountChanged);
    }
    if expected.server_url != received.server.as_str() || expected.username != received.username {
        return Err(Error::IdentityMismatch);
    }
    Ok(())
}

fn commit_reauthentication(
    expected: &tasks_core::Account,
    received: &tasks_auth::Account,
    accounts: &[tasks_core::Account],
    password: &str,
    write_credential: impl FnOnce(&str, &str) -> Result<(), tasks_auth::Error>,
) -> Result<(), Error> {
    validate_reauthentication(expected, received, accounts)?;
    write_credential(&expected.id, password)?;
    Ok(())
}

/// A manual credential must be an app password, never the main account password.
pub fn add_with_app_password(
    store: &mut Store,
    url: &str,
    allow_http: bool,
    username: &str,
    password: &str,
) -> Result<String, Error> {
    let server = ServerUrl::parse(url, allow_http)?;
    if username.trim().is_empty() || password.is_empty() {
        return Err(tasks_auth::Error::InvalidResponse.into());
    }
    save_new_account(
        store,
        &server,
        username,
        password,
        tasks_auth::store_password,
    )
}

pub fn check_new_account(store: &Store, server: &ServerUrl, username: &str) -> Result<(), Error> {
    let accounts = store.accounts().map_err(Error::AccountRead)?;
    if accounts.iter().any(|a| {
        a.username.trim().eq_ignore_ascii_case(username.trim())
            && ServerUrl::parse(&a.server_url, true)
                .is_ok_and(|url| url.as_str() == server.as_str())
    }) {
        return Err(Error::DuplicateAccount);
    }
    Ok(())
}

fn save_new_account(
    store: &mut Store,
    server: &ServerUrl,
    username: &str,
    password: &str,
    write: impl FnOnce(&str, &str) -> Result<(), tasks_auth::Error>,
) -> Result<String, Error> {
    // A competing login must not overwrite the winning credential and then delete it
    // during duplicate-insert cleanup. The profile lock excludes other processes.
    static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    check_new_account(store, server, username)?;
    let retained = store
        .accounts_by_state(true)
        .map_err(Error::AccountRead)?
        .into_iter()
        .find(|a| {
            a.username.trim().eq_ignore_ascii_case(username.trim())
                && ServerUrl::parse(&a.server_url, true)
                    .is_ok_and(|url| url.as_str() == server.as_str())
        });
    if let Some(account) = retained {
        // Preserve pre-upgrade UUIDs and all existing foreign keys.
        write(&account.id, password)?;
        if let Err(error) = store.set_signed_out(&account.id, false) {
            return cleanup_failed_save(&account.id, error);
        }
        return Ok(account.id);
    }
    let id = store
        .account_id(server.as_str(), username)
        .map_err(Error::AccountRead)?;
    write(&id, password)?;
    persist_account(store, &id, server.as_str(), username.trim())?;
    Ok(id)
}

fn persist_account(store: &mut Store, id: &str, url: &str, username: &str) -> Result<(), Error> {
    if let Err(error) = store.insert_account(id, url, username) {
        return cleanup_failed_save(id, error);
    }
    Ok(())
}

fn cleanup_failed_save<T>(id: &str, error: tasks_core::Error) -> Result<T, Error> {
    match tasks_auth::delete_password(id) {
        Ok(()) if matches!(error, tasks_core::Error::DuplicateAccount) => {
            Err(Error::DuplicateAccount)
        }
        Ok(()) => Err(Error::Database(error)),
        Err(_) => Err(Error::Cleanup {
            account_id: id.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_work_survives_sign_out_restart_and_same_identity_login() {
        let path = std::env::temp_dir().join(format!("tasks-{}.db", Uuid::new_v4()));
        let mut store = Store::open(&path).unwrap();
        store
            .insert_account("legacy", "https://Cloud.Example:443/team", "Alice")
            .unwrap();
        let list = store.create_list("legacy", "Private").unwrap();
        let task = store.create_task(&list, "Offline").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        let before = store.pending_count().unwrap();
        assert!(before > 0);
        let account = store.accounts().unwrap().remove(0);
        sign_out_with(&mut store, &account, |id| {
            assert_eq!(id, "legacy");
            Ok(())
        })
        .unwrap();
        drop(store);
        let mut store = Store::open(&path).unwrap();
        assert!(store.accounts().unwrap().is_empty());
        assert_eq!(store.pending_count().unwrap(), 0);
        assert!(store.due_local_reminders(101).unwrap().is_empty());
        let server = ServerUrl::parse("https://cloud.example/team/", false).unwrap();
        let other = save_new_account(&mut store, &server, "Bob", "unused", |_, _| Ok(())).unwrap();
        assert!(store.lists(&other).unwrap().is_empty());
        let id = save_new_account(&mut store, &server, " alice ", "unused", |id, _| {
            assert_eq!(id, "legacy");
            Ok(())
        })
        .unwrap();
        assert_eq!(id, "legacy");
        assert_eq!(store.tasks(&list).unwrap()[0].id, task);
        assert_eq!(store.pending_count().unwrap(), before);
        assert_eq!(store.due_local_reminders(101).unwrap().len(), 1);
        assert_eq!(store.account_id(server.as_str(), "BOB").unwrap(), other);
        assert_ne!(
            store
                .account_id("https://cloud.example/other/", "Bob")
                .unwrap(),
            other
        );
        drop(store);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn browser_callback_for_connected_user_does_not_add_an_account() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            time::Duration,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/cloud", listener.local_addr().unwrap());
        let mut store = Store::in_memory().unwrap();
        let original = store.create_account(&url, "alice").unwrap();
        let responses = [
            format!(
                r#"{{"login":"{url}/login","poll":{{"endpoint":"{url}/poll","token":"fixture"}}}}"#
            ),
            format!(r#"{{"server":"{url}/","loginName":"alice","appPassword":"fixture"}}"#),
        ];
        let worker = std::thread::spawn(move || {
            for body in responses {
                let (mut client, _) = listener.accept().unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                assert!(client.read(&mut [0; 4096]).unwrap() > 0);
                write!(
                    client,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let mut pending = PendingAccount::start(&url, true).unwrap();
        assert!(matches!(
            pending.poll(&mut store),
            Err(Error::DuplicateAccount)
        ));
        worker.join().unwrap();
        let accounts = store.accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, original);
    }

    #[test]
    fn explicit_reconnect_writes_only_the_existing_credential() {
        let mut store = Store::in_memory().unwrap();
        let id = store
            .create_account("https://example.test/cloud/", "alice")
            .unwrap();
        let accounts = store.accounts().unwrap();
        let identity = tasks_auth::Account {
            server: ServerUrl::parse("https://example.test/cloud", false).unwrap(),
            username: "alice".into(),
        };
        let mut written = None;
        commit_reauthentication(&accounts[0], &identity, &accounts, "fixture", |key, _| {
            written = Some(key.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(written, Some(id));
        assert_eq!(store.accounts().unwrap(), accounts);
    }

    #[test]
    fn duplicate_sign_in_preserves_account_and_never_touches_vault() {
        let mut store = Store::in_memory().unwrap();
        let original = store
            .create_account("https://Cloud.Example:443/team", "Alice")
            .unwrap();
        let list = store.create_list(&original, "Offline").unwrap();
        let server = ServerUrl::parse("https://cloud.example/team///", false).unwrap();
        let result = save_new_account(&mut store, &server, " alice ", "unused", |_, _| {
            panic!("duplicate must not write credentials")
        });
        assert!(matches!(result, Err(Error::DuplicateAccount)));
        assert!(matches!(
            add_with_app_password(&mut store, server.as_str(), false, "ALICE", "unused"),
            Err(Error::DuplicateAccount)
        ));
        assert_eq!(store.accounts().unwrap().len(), 1);
        assert_eq!(store.lists(&original).unwrap()[0].id, list);
        check_new_account(&store, &server, "bob").unwrap();
        for url in [
            "https://cloud.example/Team",
            "https://cloud.example:8443/team",
            "https://other.example/team",
        ] {
            check_new_account(&store, &ServerUrl::parse(url, false).unwrap(), "Alice").unwrap();
        }
    }

    #[test]
    fn concurrent_add_after_preflight_cannot_insert_a_second_account() {
        let mut store = Store::in_memory().unwrap();
        let server = ServerUrl::parse("https://cloud.example/team", false).unwrap();
        check_new_account(&store, &server, "alice").unwrap();
        store
            .insert_account("first", server.as_str(), "Alice")
            .unwrap();
        assert!(matches!(
            store.insert_account("second", "https://cloud.example/team", " alice "),
            Err(tasks_core::Error::DuplicateAccount)
        ));
        assert_eq!(store.accounts().unwrap()[0].id, "first");
        assert_eq!(store.accounts().unwrap().len(), 1);
    }

    #[test]
    fn manual_account_rejects_empty_credentials_before_storing_anything() {
        let mut store = Store::in_memory().unwrap();
        assert!(
            add_with_app_password(&mut store, "https://example.test/", false, "alice", "").is_err()
        );
        assert!(
            add_with_app_password(
                &mut store,
                "https://example.test/",
                false,
                "  ",
                "app-password"
            )
            .is_err()
        );
        assert!(store.accounts().unwrap().is_empty());
    }

    #[test]
    fn account_removal_does_not_delete_credentials_when_local_work_exists() {
        use std::cell::Cell;
        let mut store = Store::in_memory().unwrap();
        let id = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        store.create_list(&id, "Offline").unwrap();
        let account = store.accounts().unwrap().remove(0);
        let called = Cell::new(false);
        let result = remove_account_with(&mut store, &account, |_| {
            called.set(true);
            Ok(())
        });
        assert!(matches!(
            result,
            Err(Error::RemovalBlocked(
                tasks_core::Error::AccountHasLocalChanges
            ))
        ));
        assert!(!called.get());
        assert_eq!(store.accounts().unwrap().len(), 1);
    }

    #[test]
    fn failed_credential_removal_preserves_account() {
        let mut store = Store::in_memory().unwrap();
        store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let account = store.accounts().unwrap().remove(0);
        let result = remove_account_with(&mut store, &account, |_| {
            Err(tasks_auth::Error::CredentialStore)
        });
        assert!(matches!(
            result,
            Err(Error::Auth(tasks_auth::Error::CredentialStore))
        ));
        assert_eq!(store.accounts().unwrap(), vec![account]);
    }

    #[test]
    fn local_data_remains_if_changes_arrive_after_credential_removal() {
        let path = std::env::temp_dir().join(format!("tasks-{}.db", Uuid::new_v4()));
        let mut store = Store::open(&path).unwrap();
        let id = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let account = store.accounts().unwrap().remove(0);
        let result = remove_account_with(&mut store, &account, |_| {
            let mut other = Store::open(&path).unwrap();
            other.create_list(&id, "New local work").unwrap();
            Ok(())
        });
        assert!(matches!(
            result,
            Err(Error::RemovalAfterCredential(
                tasks_core::Error::AccountHasLocalChanges
            ))
        ));
        assert_eq!(store.accounts().unwrap(), vec![account]);
        assert_eq!(store.lists(&id).unwrap()[0].title, "New local work");
        drop(store);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reauthentication_requires_exact_existing_account_identity() {
        let expected = tasks_core::Account {
            id: "id".into(),
            server_url: "https://example.test/cloud/".into(),
            username: "alice".into(),
        };
        let candidate = |url: &str, username: &str| tasks_auth::Account {
            server: ServerUrl::parse(url, false).unwrap(),
            username: username.into(),
        };
        assert!(
            validate_reauthentication(
                &expected,
                &candidate("https://example.test/cloud/", "alice"),
                std::slice::from_ref(&expected)
            )
            .is_ok()
        );
        assert!(matches!(
            validate_reauthentication(
                &expected,
                &candidate("https://example.test/cloud/", "bob"),
                std::slice::from_ref(&expected)
            ),
            Err(Error::IdentityMismatch)
        ));
        assert!(matches!(
            validate_reauthentication(
                &expected,
                &candidate("https://example.test/other/", "alice"),
                std::slice::from_ref(&expected)
            ),
            Err(Error::IdentityMismatch)
        ));
        assert!(matches!(
            validate_reauthentication(
                &expected,
                &candidate("https://elsewhere.test/cloud/", "alice"),
                std::slice::from_ref(&expected)
            ),
            Err(Error::IdentityMismatch)
        ));
        assert!(matches!(
            validate_reauthentication(
                &expected,
                &candidate("https://example.test/cloud/", "alice"),
                &[]
            ),
            Err(Error::AccountChanged)
        ));
    }

    #[test]
    fn wrong_reauthentication_identity_never_replaces_credential() {
        use std::cell::Cell;
        let expected = tasks_core::Account {
            id: "account-id".into(),
            server_url: "https://example.test/cloud/".into(),
            username: "alice".into(),
        };
        let candidate = tasks_auth::Account {
            server: ServerUrl::parse("https://example.test/cloud/", false).unwrap(),
            username: "bob".into(),
        };
        let wrote = Cell::new(false);
        let result = commit_reauthentication(
            &expected,
            &candidate,
            std::slice::from_ref(&expected),
            "candidate-secret",
            |_, _| {
                wrote.set(true);
                Ok(())
            },
        );
        assert!(matches!(result, Err(Error::IdentityMismatch)));
        assert!(!wrote.get());
        let matching = tasks_auth::Account {
            server: ServerUrl::parse("https://example.test/cloud/", false).unwrap(),
            username: "alice".into(),
        };
        commit_reauthentication(
            &expected,
            &matching,
            std::slice::from_ref(&expected),
            "candidate-secret",
            |id, password| {
                assert_eq!(id, "account-id");
                assert_eq!(password, "candidate-secret");
                wrote.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(wrote.get());
    }
}

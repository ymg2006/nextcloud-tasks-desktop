//! Opt-in test that uses a uniquely named temporary OS credential entry.
use tasks_auth::{delete_password, read_password, store_password};
use zeroize::Zeroizing;

struct FixtureCredential(String);

impl Drop for FixtureCredential {
    fn drop(&mut self) {
        let _ = delete_password(&self.0);
    }
}

#[test]
#[ignore = "requires explicit permission to create a temporary OS credential"]
fn platform_vault_round_trip_and_removal() {
    assert_eq!(
        std::env::var("NEXTCLOUD_VAULT_FIXTURE").as_deref(),
        Ok("yes")
    );
    let id = std::env::var("NEXTCLOUD_VAULT_FIXTURE_ID").unwrap();
    assert!(id.starts_with("fixture-") && id.len() > 30);
    let fixture = FixtureCredential(id);
    assert!(read_password(&fixture.0).is_err());
    let secret = Zeroizing::new("temporary-vault-fixture-value".to_owned());
    store_password(&fixture.0, &secret).unwrap();
    let recovered = Zeroizing::new(read_password(&fixture.0).unwrap());
    assert!(recovered.as_str() == secret.as_str());
    delete_password(&fixture.0).unwrap();
    assert!(read_password(&fixture.0).is_err());
    delete_password(&fixture.0).unwrap();
}

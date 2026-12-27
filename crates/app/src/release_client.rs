use semver::Version;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const API: &str = "https://api.github.com/repos/ymg2006/nextcloud-tasks-desktop/releases/latest";
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct Release {
    pub version: String,
    pub filename: String,
    package_url: String,
    sums_url: String,
    expected: std::sync::Arc<std::sync::OnceLock<String>>,
}

fn trusted(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "api.github.com"
                    | "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent("NextTasks updater")
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !trusted(attempt.url()) {
                attempt.error("untrusted or excessive redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| e.to_string())
}

fn request(url: &str, limit: u64) -> Result<reqwest::blocking::Response, String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| e.to_string())?;
    if !trusted(&parsed) {
        return Err("Untrusted release URL".into());
    }
    let response = client()?
        .get(parsed)
        .timeout(Duration::from_secs(if limit == MAX_PACKAGE {
            300
        } else {
            30
        }))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url().to_string())?;
    if response.content_length().is_some_and(|n| n > limit) {
        return Err("Release file exceeds size limit".into());
    }
    Ok(response)
}

fn fetch(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    request(url, limit)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Release file exceeds size limit".into());
    }
    Ok(bytes)
}

fn filename(version: &str) -> Result<String, String> {
    let suffix = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => format!("nextcloud-tasks-desktop-{version}-windows-x64.msi"),
        ("macos", "aarch64") => format!("nextcloud-tasks-desktop-{version}-macos-ARM64.pkg"),
        ("macos", "x86_64") => format!("nextcloud-tasks-desktop-{version}-macos-X64.pkg"),
        ("linux", "x86_64") => format!("nextcloud-tasks-desktop_{version}_amd64.deb"),
        _ => return Err("No installer is available for this platform".into()),
    };
    Ok(suffix)
}

fn latest() -> Result<Release, String> {
    let data = fetch(API, 1024 * 1024)?;
    parse_release(&data)
}

fn parse_release(data: &[u8]) -> Result<Release, String> {
    let json: serde_json::Value = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    if json["draft"].as_bool() != Some(false) || json["prerelease"].as_bool() != Some(false) {
        return Err("Latest release is not stable".into());
    }
    let tag = json["tag_name"].as_str().ok_or("Missing release tag")?;
    let version = Version::parse(tag.strip_prefix('v').ok_or("Invalid release tag")?)
        .map_err(|e| e.to_string())?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err("Invalid stable version".into());
    }
    let version = version.to_string();
    let filename = filename(&version)?;
    let assets = json["assets"].as_array().ok_or("Missing release assets")?;
    let asset = |name: &str| -> Result<String, String> {
        let mut found = assets.iter().filter(|a| a["name"].as_str() == Some(name));
        let value = found
            .next()
            .and_then(|a| a["browser_download_url"].as_str())
            .ok_or_else(|| format!("Missing release asset: {name}"))?;
        if found.next().is_some() {
            return Err(format!("Duplicate release asset: {name}"));
        }
        let expected = format!(
            "https://github.com/ymg2006/nextcloud-tasks-desktop/releases/download/{tag}/{name}"
        );
        if value != expected {
            return Err("Unexpected release asset URL".into());
        }
        Ok(value.to_owned())
    };
    Ok(Release {
        package_url: asset(&filename)?,
        sums_url: asset("SHA256SUMS")?,
        version,
        filename,
        expected: Default::default(),
    })
}

pub(super) fn check() -> Result<Option<Release>, String> {
    let release = latest()?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    let remote = Version::parse(&release.version).map_err(|e| e.to_string())?;
    Ok(is_newer(&remote, &current).then_some(release))
}

fn is_newer(remote: &Version, current: &Version) -> bool {
    remote > current
}

fn package_digest(mut reader: impl Read) -> Result<String, String> {
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    let mut hash = Sha256::new();
    loop {
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > MAX_PACKAGE {
            return Err("Installer exceeds size limit".into());
        }
        hash.update(&buffer[..n]);
    }
    if size == 0 {
        return Err("Empty installer".into());
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn checksum(sums: &[u8], filename: &str) -> Result<String, String> {
    let text = std::str::from_utf8(sums).map_err(|e| e.to_string())?;
    let mut matches = text.lines().filter_map(|line| {
        let (hash, name) = line.split_once("  ")?;
        (name == filename).then_some(hash)
    });
    let hash = matches.next().ok_or("Installer checksum missing")?;
    if matches.next().is_some() || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid installer checksum".into());
    }
    Ok(hash.to_ascii_lowercase())
}

impl Release {
    pub(super) fn verify(&self, path: &Path) -> Result<(), String> {
        let expected = self.expected.get().ok_or("Installer checksum not loaded")?;
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        if package_digest(file)? != *expected {
            return Err("Installer checksum does not match".into());
        }
        Ok(())
    }
    pub(super) fn download(&self, directory: &Path) -> Result<PathBuf, String> {
        let expected = checksum(&fetch(&self.sums_url, 1024 * 1024)?, &self.filename)?;
        if self.expected.get().is_some_and(|old| old != &expected) {
            return Err("Release checksum changed".into());
        }
        let _ = self.expected.set(expected.clone());
        let mut download = request(&self.package_url, MAX_PACKAGE)?.take(MAX_PACKAGE + 1);
        let path = directory.join(&self.filename);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| e.to_string())?;
        let result = std::io::copy(&mut download, &mut file).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result
            .map_err(|e| e.to_string())
            .and_then(|_| self.verify(&path))
        {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_checksums_and_urls() {
        let hash = "a".repeat(64);
        assert_eq!(
            checksum(format!("{hash}  file.msi\n").as_bytes(), "file.msi").unwrap(),
            hash
        );
        assert!(checksum(b"bad  file.msi", "file.msi").is_err());
        assert!(
            checksum(
                format!("{hash}  file.msi\n{hash}  file.msi\n").as_bytes(),
                "file.msi"
            )
            .is_err()
        );
        assert!(!trusted(
            &reqwest::Url::parse("https://github.com.evil.example/a").unwrap()
        ));
        assert!(!trusted(
            &reqwest::Url::parse("http://github.com/a").unwrap()
        ));
    }
    #[test]
    fn rejects_invalid_releases_and_detects_versions() {
        assert!(parse_release(b"{}").is_err());
        assert!(
            parse_release(br#"{"draft":false,"prerelease":false,"tag_name":"v1.2.3","assets":[]}"#)
                .is_err()
        );
        assert!(is_newer(
            &Version::parse("1.10.0").unwrap(),
            &Version::parse("1.9.9").unwrap()
        ));
        assert!(!is_newer(
            &Version::parse("1.9.9").unwrap(),
            &Version::parse("1.9.9").unwrap()
        ));
    }
    #[test]
    fn verify_rejects_tampering() {
        let expected = std::sync::Arc::new(std::sync::OnceLock::new());
        expected
            .set(package_digest(&b"original"[..]).unwrap())
            .unwrap();
        let release = Release {
            version: "1.0.0".into(),
            filename: "test".into(),
            package_url: String::new(),
            sums_url: String::new(),
            expected,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test");
        std::fs::write(&path, b"original").unwrap();
        assert!(release.verify(&path).is_ok());
        std::fs::write(&path, b"tampered").unwrap();
        assert!(release.verify(&path).is_err());
    }
    #[test]
    #[ignore = "downloads a published release from GitHub"]
    fn live_download() {
        let release = latest().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = release.download(dir.path()).unwrap();
        release.verify(&path).unwrap();
    }
}

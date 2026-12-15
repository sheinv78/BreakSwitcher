use crate::http;
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    process::Command,
    time::{Duration, SystemTime},
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

const REPO: &str = "sheinv78/BreakSwitcher";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_INSTALLER: u64 = 16 * 1024 * 1024;
const ENABLED: &str = "updates.enabled";

#[derive(Debug)]
struct Release {
    path: String,
    size: usize,
    hash: [u8; 32],
}

fn version(value: &str) -> Option<[u16; 3]> {
    let mut parts = value.split('.');
    let mut result = [0; 3];
    for item in &mut result {
        let part = parts.next()?;
        *item = part.parse().ok()?;
        if part != item.to_string() {
            return None;
        }
    }
    parts.next().is_none().then_some(result)
}

fn latest(data: &[u8], current: &str) -> Option<Release> {
    let release: serde_json::Value = serde_json::from_slice(data).ok()?;
    if release["draft"].as_bool()? || release["prerelease"].as_bool()? {
        return None;
    }
    let tag = release["tag_name"].as_str()?;
    let number = tag.strip_prefix('v')?;
    if version(number)? <= version(current)? {
        return None;
    }
    let name = format!("BreakSwitcher-{number}-win-x64-setup.exe");
    let path = format!("/{REPO}/releases/download/{tag}/{name}");
    let asset = release["assets"]
        .as_array()?
        .iter()
        .find(|a| a["name"] == name)?;
    let size = asset["size"].as_u64()?;
    if !(1..=MAX_INSTALLER).contains(&size)
        || asset["state"] != "uploaded"
        || asset["browser_download_url"] != format!("https://github.com{path}")
    {
        return None;
    }
    let digest = asset["digest"].as_str()?.strip_prefix("sha256:")?;
    if digest.len() != 64 || !digest.is_ascii() {
        return None;
    }
    let mut hash = [0; 32];
    for (index, item) in hash.iter_mut().enumerate() {
        *item = u8::from_str_radix(&digest[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(Release {
        path,
        size: size as usize,
        hash,
    })
}

fn sha256(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut hash = [0; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len().try_into().ok()?,
            hash.as_mut_ptr(),
            32,
        )
    };
    (status >= 0).then_some(hash)
}

fn verified(path: &Path, release: &Release) -> Option<File> {
    // Пока установщик запускается, запрещаем запись и замену проверенного файла.
    let mut lock = File::options().read(true).share_mode(1).open(path).ok()?;
    if lock.metadata().ok()?.len() != release.size as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(release.size);
    lock.read_to_end(&mut bytes).ok()?;
    (sha256(&bytes)? == release.hash).then_some(lock)
}

fn check(
    dir: &Path,
    fetch: impl Fn(&str, &str, usize, bool) -> Option<Vec<u8>>,
    launch: impl FnOnce(&Path),
) -> Option<()> {
    let enabled = dir.join(ENABLED);
    if !enabled.is_file() {
        return None;
    }
    let pending = dir.join("pending-setup.exe");
    let _ = fs::remove_file(&pending);
    let last = dir.join("last-check");
    if let Ok(time) = fs::metadata(&last).and_then(|meta| meta.modified())
        && SystemTime::now()
            .duration_since(time)
            .is_ok_and(|d| d < DAY)
    {
        return None;
    }
    // Только отметка времени. Никакие сведения о вводе на диск не попадают.
    fs::write(last, []).ok()?;
    let api = format!("/repos/{REPO}/releases/latest");
    let data = fetch("api.github.com", &api, 256 * 1024, false)?;
    let release = latest(&data, env!("CARGO_PKG_VERSION"))?;
    let bytes = fetch("github.com", &release.path, release.size, true)?;
    if bytes.len() != release.size || sha256(&bytes)? != release.hash {
        return None;
    }
    File::create_new(&pending).ok()?.write_all(&bytes).ok()?;
    let _lock = verified(&pending, &release)?;
    if enabled.is_file() {
        launch(&pending);
    }
    Some(())
}

pub fn start() {
    let Ok(exe) = env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    if !dir.join(ENABLED).is_file() {
        return;
    }
    let dir = dir.to_owned();
    let _ = std::thread::Builder::new().spawn(move || {
        loop {
            check(&dir, http::get, |file| {
                let _ = Command::new(file)
                    .current_dir(&dir)
                    .args([
                        "/VERYSILENT",
                        "/SUPPRESSMSGBOXES",
                        "/NORESTART",
                        "/SP-",
                        "/AUTOUPDATE=1",
                    ])
                    .spawn();
            });
            std::thread::sleep(DAY);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;
    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn metadata() -> serde_json::Value {
        let name = "BreakSwitcher-1.10.0-win-x64-setup.exe";
        json!({
            "tag_name":"v1.10.0", "prerelease":false, "draft":false,
            "assets":[{"name": name, "size":3, "state":"uploaded",
                "digest":format!("sha256:{HASH}"),
                "browser_download_url":format!("https://github.com/{REPO}/releases/download/v1.10.0/{name}")}]
        })
    }

    #[test]
    fn requires_newer_stable_release_and_exact_asset() {
        let parse = |m: serde_json::Value| latest(m.to_string().as_bytes(), "1.9.0");
        let valid = metadata();
        assert!(parse(valid.clone()).is_some());
        for current in ["1.10.0", "2.0.0", "1.10.1"] {
            assert!(latest(valid.to_string().as_bytes(), current).is_none());
        }
        for field in ["draft", "prerelease"] {
            let mut bad = valid.clone();
            bad[field] = json!(true);
            assert!(parse(bad).is_none());
        }
        for (field, value) in [
            ("size", json!(MAX_INSTALLER + 1)),
            ("size", json!(0)),
            ("state", json!("pending")),
            (
                "browser_download_url",
                json!("https://example.org/setup.exe"),
            ),
            ("digest", json!(null)),
            ("digest", json!("sha256:wrong")),
            ("name", json!("arbitrary.exe")),
        ] {
            let mut bad = valid.clone();
            bad["assets"][0][field] = value;
            assert!(parse(bad).is_none());
        }
        for v in [
            "../1.2.3",
            "1.2.3-preview",
            "1.2",
            "01.2.3",
            "+2.1.0",
            "1.2.3.4",
        ] {
            assert!(version(v).is_none());
        }
    }

    #[test]
    fn updates_only_with_consent_and_verified_bytes_once_a_day() {
        let root = env::current_dir().unwrap().join("target").join(format!(
            "update-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let runs = Cell::new(0);
        let run = |path: &Path| {
            assert_eq!(fs::read(path).unwrap(), b"abc");
            assert!(File::create(path).is_err());
            runs.set(runs.get() + 1);
        };
        let offline = |_: &str, _: &str, _: usize, _: bool| panic!("Unexpected network request");
        assert!(check(&root, offline, run).is_none());
        let enabled = root.join(ENABLED);
        fs::write(&enabled, []).unwrap();
        let fetch = |host: &str, path: &str, limit: usize, redirect: bool| {
            if host == "api.github.com" {
                assert!(!redirect);
                assert_eq!(path, format!("/repos/{REPO}/releases/latest"));
                return Some(metadata().to_string().into_bytes());
            }
            assert_eq!(host, "github.com");
            assert!(redirect);
            assert_eq!(limit, 3);
            Some(b"abc".to_vec())
        };
        assert!(check(&root, fetch, run).is_some());
        assert!(check(&root, offline, run).is_none());
        let last = root.join("last-check");
        fs::remove_file(&last).unwrap();
        assert!(
            check(
                &root,
                |host, path, limit, redirect| {
                    if redirect {
                        Some(b"bad".to_vec())
                    } else {
                        fetch(host, path, limit, redirect)
                    }
                },
                run
            )
            .is_none()
        );
        assert_eq!(runs.get(), 1);
        fs::remove_file(&last).unwrap();
        fs::remove_file(enabled).unwrap();
        fs::remove_dir(root).unwrap();
    }
}

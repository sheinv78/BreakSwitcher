use crate::http;
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

const REPO: &str = "sheinv78/BreakSwitcher";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_INSTALLER: u64 = 16 * 1024 * 1024;
const ENABLED: &str = "updates.enabled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Disabled,
    Scheduled,
    Checking,
    Current,
    Installing,
    Failed,
}

impl Status {
    pub fn can_check(self) -> bool {
        matches!(self, Self::Scheduled | Self::Current | Self::Failed)
    }
}

enum Latest {
    Current,
    Upgrade(Release),
}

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

fn latest(data: &[u8], current: &str) -> Option<Latest> {
    let release: serde_json::Value = serde_json::from_slice(data).ok()?;
    if release["draft"].as_bool()? || release["prerelease"].as_bool()? {
        return None;
    }
    let tag = release["tag_name"].as_str()?;
    let number = tag.strip_prefix('v')?;
    if version(number)? <= version(current)? {
        return Some(Latest::Current);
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
    Some(Latest::Upgrade(Release {
        path,
        size: size as usize,
        hash,
    }))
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
    launch: impl FnOnce(&Path) -> Option<()>,
) -> Option<Status> {
    let enabled = dir.join(ENABLED);
    if !enabled.is_file() {
        return Some(Status::Disabled);
    }
    let pending = dir.join("pending-setup.exe");
    let _ = fs::remove_file(&pending);
    // В Windows повторная запись пустого файла может сохранить старую дату.
    File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("last-check"))
        .and_then(|file| file.set_modified(SystemTime::now()))
        .ok()?;
    let api = format!("/repos/{REPO}/releases/latest");
    let data = fetch("api.github.com", &api, 256 * 1024, false)?;
    let Latest::Upgrade(release) = latest(&data, env!("CARGO_PKG_VERSION"))? else {
        return Some(Status::Current);
    };
    let bytes = fetch("github.com", &release.path, release.size, true)?;
    if bytes.len() != release.size || sha256(&bytes)? != release.hash {
        return None;
    }
    File::create_new(&pending).ok()?.write_all(&bytes).ok()?;
    let _lock = verified(&pending, &release)?;
    if !enabled.is_file() {
        return Some(Status::Disabled);
    }
    launch(&pending)?;
    Some(Status::Installing)
}

fn run_check(dir: &Path) -> (Status, Option<Child>) {
    let mut setup = None;
    let status = check(dir, http::get, |file| {
        setup = Some(
            Command::new(file)
                .current_dir(dir)
                .args([
                    "/VERYSILENT",
                    "/SUPPRESSMSGBOXES",
                    "/NORESTART",
                    "/SP-",
                    "/AUTOUPDATE=1",
                ])
                .spawn()
                .ok()?,
        );
        Some(())
    })
    .unwrap_or(Status::Failed);
    (status, setup)
}

pub struct Updater {
    dir: PathBuf,
    last: Option<SystemTime>,
    status: Status,
    worker: Option<JoinHandle<(Status, Option<Child>)>>,
    setup: Option<Child>,
}

impl Updater {
    pub fn new(dir: &Path) -> Self {
        let enabled = dir.join(ENABLED).is_file();
        Self {
            dir: dir.to_owned(),
            last: fs::metadata(dir.join("last-check"))
                .and_then(|m| m.modified())
                .ok(),
            status: if enabled {
                Status::Scheduled
            } else {
                Status::Disabled
            },
            worker: None,
            setup: None,
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    fn due(&self, now: SystemTime) -> bool {
        self.last
            .and_then(|time| now.duration_since(time).ok())
            .is_none_or(|elapsed| elapsed >= DAY)
    }

    // Общий таймер окна учитывает сон компьютера. Сеть работает в отдельном
    // потоке, повторное нажатие не запускает второй установщик.
    pub fn tick(&mut self, manual: bool) {
        if let Some(setup) = &mut self.setup {
            // При успешном обновлении установщик закрывает этот экземпляр до замены EXE.
            if !matches!(setup.try_wait(), Ok(None)) {
                self.setup = None;
                self.status = Status::Failed;
            }
        } else if let Some(worker) = self.worker.take_if(|handle| handle.is_finished()) {
            (self.status, self.setup) = worker.join().unwrap_or((Status::Failed, None));
        } else if self.status.can_check() {
            let now = SystemTime::now();
            if manual || self.due(now) {
                self.last = Some(now);
                let dir = self.dir.clone();
                self.worker = thread::Builder::new().spawn(move || run_check(&dir)).ok();
                self.status = if self.worker.is_some() {
                    Status::Checking
                } else {
                    Status::Failed
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{cell::Cell, env};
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
        assert!(matches!(parse(valid.clone()), Some(Latest::Upgrade(_))));
        for current in ["1.10.0", "2.0.0", "1.10.1"] {
            assert!(matches!(
                latest(valid.to_string().as_bytes(), current),
                Some(Latest::Current)
            ));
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

    fn test_dir() -> PathBuf {
        let root = env::current_dir().unwrap().join("target").join(format!(
            "update-test-{}-{:?}-{}",
            std::process::id(),
            thread::current().id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn reuses_the_last_attempt_after_restart_and_refreshes_an_empty_file() {
        let root = test_dir();
        let enabled = root.join(ENABLED);
        let last = root.join("last-check");
        fs::write(&enabled, []).unwrap();
        let now = SystemTime::now();
        assert!(Updater::new(&root).due(now));
        File::create(&last)
            .unwrap()
            .set_modified(now - DAY * 2)
            .unwrap();
        assert!(Updater::new(&root).due(now));
        let current = |_: &str, _: &str, _: usize, redirect: bool| {
            assert!(!redirect);
            let mut data = metadata();
            data["tag_name"] = json!("v0.0.1");
            Some(data.to_string().into_bytes())
        };
        assert_eq!(
            check(&root, current, |_| panic!("Unexpected install")),
            Some(Status::Current)
        );
        let mut updater = Updater::new(&root);
        let attempt = updater.last.unwrap();
        assert!(attempt.duration_since(now).is_ok());
        assert_eq!(fs::metadata(&last).unwrap().len(), 0);
        assert!(!updater.due(attempt + DAY - Duration::from_secs(1)));
        assert!(updater.due(attempt + DAY));
        assert!(updater.due(attempt - Duration::from_secs(1)));
        updater.tick(false);
        assert_eq!(updater.status(), Status::Scheduled);
        // Вне расписания запускаем проверку, но запрет сети она тоже обязана учесть.
        fs::remove_file(&enabled).unwrap();
        updater.tick(true);
        assert_eq!(updater.status(), Status::Checking);
        assert!(!updater.status().can_check());
        assert_eq!(updater.worker.unwrap().join().unwrap().0, Status::Disabled);
        fs::remove_file(&last).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn updates_only_with_consent_and_verified_bytes() {
        let root = test_dir();
        let runs = Cell::new(0);
        let run = |path: &Path| {
            assert_eq!(fs::read(path).unwrap(), b"abc");
            assert!(File::create(path).is_err());
            runs.set(runs.get() + 1);
            Some(())
        };
        let offline = |_: &str, _: &str, _: usize, _: bool| panic!("Unexpected network request");
        assert_eq!(check(&root, offline, run), Some(Status::Disabled));
        let mut disabled = Updater::new(&root);
        disabled.tick(true);
        assert_eq!(disabled.status(), Status::Disabled);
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
        assert_eq!(check(&root, fetch, run), Some(Status::Installing));
        let last = root.join("last-check");
        assert!(check(&root, |_, _, _, _| None, run).is_none());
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

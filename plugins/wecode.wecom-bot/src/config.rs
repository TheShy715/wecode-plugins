use fs2::FileExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const SETTINGS: &str = "settings.json";
const LIMIT: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub(crate) version: u8,
    pub bot_id: String,
    pub secret: String,
    #[serde(default)]
    pub host_port: Option<u16>,
    #[cfg(feature = "fixture")]
    #[serde(default)]
    pub fixture_peer: Option<std::net::SocketAddr>,
    #[cfg(feature = "fixture")]
    #[serde(default)]
    pub fixture_media_peer: Option<std::net::SocketAddr>,
    #[cfg(feature = "fixture")]
    #[serde(default)]
    pub fixture_media_ca: Option<String>,
    pub private_user: String,
    #[serde(default)]
    pub allowed_group: Option<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub notify_completion: bool,
    #[serde(default)]
    pub media_origins: Vec<String>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

#[derive(Clone)]
pub struct StateDir(PathBuf, bool);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunStatus {
    pub id: String,
    pub phase: Phase,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Connecting,
    Online,
    Reconnecting,
    Displaced,
    Unauthorized,
    Offline,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StopRequest {
    id: String,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// fs2 uses different OS error codes for an occupied lease on Unix and Windows.
fn try_exclusive(file: &File) -> io::Result<bool> {
    match FileExt::try_lock_exclusive(file) {
        Ok(()) => Ok(true),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

impl Settings {
    pub(crate) fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 256
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.@-".contains(&c))
    }

    pub(crate) fn valid_secret(secret: &str) -> bool {
        !secret.is_empty() && secret.len() <= 4096 && !secret.chars().any(char::is_control)
    }

    fn validate(&self) -> io::Result<()> {
        let mut tool_names = HashSet::new();
        if self.version != 1
            || !Self::valid_id(&self.bot_id)
            || !Self::valid_id(&self.private_user)
            || self
                .allowed_group
                .as_deref()
                .is_some_and(|group| !Self::valid_id(group))
            || self.allowed_tools.len() > 16
            || self.allowed_tools.iter().any(|name| {
                !tool_names.insert(name)
                    || name.is_empty()
                    || name.len() > 64
                    || !name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            })
            || crate::media::Origins::approved(&self.media_origins).is_err()
            || self.host_port == Some(0)
            || !Self::valid_secret(&self.secret)
        {
            return Err(invalid("invalid connection settings"));
        }
        Ok(())
    }
}

impl StateDir {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid("state directory must be absolute"));
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(invalid("state must be a private directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(invalid("state directory must be private (0700)"));
            }
        }
        #[cfg(not(unix))]
        return Err(invalid(
            "private native storage has not been enabled on this platform",
        ));
        #[cfg(unix)]
        Ok(Self(path.canonicalize()?, false))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(invalid("state file is not regular"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(invalid("state file is not private"));
            }
        }
        File::open(path)
    }

    pub(crate) fn read<T: DeserializeOwned>(&self, name: &str) -> io::Result<Option<T>> {
        let path = self.0.join(name);
        let file = match Self::open_regular(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Self::decode_private(&file).map(Some)
    }

    pub(crate) fn decode_private<T: DeserializeOwned>(file: &File) -> io::Result<T> {
        let mut data = Zeroizing::new(Vec::new());
        file.take(LIMIT + 1).read_to_end(&mut data)?;
        if data.len() as u64 > LIMIT {
            return Err(invalid("state record exceeded its size limit"));
        }
        serde_json::from_slice(&data).map_err(|_| invalid("malformed private state"))
    }

    pub(crate) fn write<T: Serialize>(&self, name: &str, value: &T) -> io::Result<()> {
        let prepared = self.prepare_json(value, |_| Ok(()))?;
        self.publish_json(name, prepared)?;
        self.sync_directory()
    }

    pub(crate) fn prepare_json<T: Serialize>(
        &self,
        value: &T,
        metadata: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<tempfile::NamedTempFile> {
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        serde_json::to_writer(&mut tmp, value)
            .map_err(|_| invalid("failed to encode private state"))?;
        tmp.flush()?;
        metadata(tmp.as_file())?;
        tmp.as_file().sync_all()?;
        Ok(tmp)
    }

    pub(crate) fn publish_json(
        &self,
        name: &str,
        prepared: tempfile::NamedTempFile,
    ) -> io::Result<()> {
        prepared
            .persist(self.0.join(name))
            .map(drop)
            .map_err(|e| e.error)
    }

    pub(crate) fn sync_directory(&self) -> io::Result<()> {
        #[cfg(unix)]
        File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn open_settings_file(&self) -> io::Result<File> {
        use std::os::unix::fs::OpenOptionsExt;
        // Pairing metadata is read or written through this opened descriptor.
        // Validate its actual object, not a prior lookup of the path.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.0.join(self.settings_name()))?;
        Self::private_settings_metadata(&file)?;
        Ok(file)
    }

    #[cfg(not(unix))]
    pub(crate) fn open_settings_file(&self) -> io::Result<File> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    #[cfg(unix)]
    pub(crate) fn private_settings_metadata(file: &File) -> io::Result<fs::Metadata> {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.mode() & 0o077 != 0 {
            return Err(invalid("settings descriptor is not a private regular file"));
        }
        Ok(metadata)
    }

    pub(crate) fn legacy(&self) -> Self {
        Self(self.0.clone(), true)
    }

    pub(crate) fn settings_name(&self) -> &str {
        if self.1 {
            "legacy-settings.json"
        } else {
            SETTINGS
        }
    }

    pub fn settings(&self) -> io::Result<Settings> {
        let settings: Settings = self
            .read(self.settings_name())?
            .ok_or_else(|| invalid("configure this connection locally first"))?;
        settings.validate()?;
        Ok(settings)
    }

    pub(crate) fn configure(
        mode: crate::setup::Mode,
        host_port: Option<u16>,
        can_add: impl Fn(&str) -> io::Result<()>,
    ) -> io::Result<Settings> {
        if matches!(mode, crate::setup::Mode::Advanced) {
            return Self::configure_advanced(host_port, can_add);
        }
        let (id, secret, owner) = crate::setup::basic(mode, can_add)?;
        Self::paired(id, secret, owner, host_port)
    }

    pub(crate) fn paired(
        bot_id: String,
        mut secret: Zeroizing<String>,
        private_user: String,
        host_port: Option<u16>,
    ) -> io::Result<Settings> {
        let settings = Settings {
            version: 1,
            bot_id,
            secret: std::mem::take(&mut *secret),
            host_port,
            #[cfg(feature = "fixture")]
            fixture_peer: None,
            #[cfg(feature = "fixture")]
            fixture_media_peer: None,
            #[cfg(feature = "fixture")]
            fixture_media_ca: None,
            private_user,
            allowed_group: None,
            allowed_tools: Vec::new(),
            notify_completion: true,
            media_origins: Vec::new(),
        };
        settings.validate()?;
        Ok(settings)
    }

    fn configure_advanced(
        host_port: Option<u16>,
        can_add: impl Fn(&str) -> io::Result<()>,
    ) -> io::Result<Settings> {
        let (bot_id, mut secret) = crate::setup::manual()?;
        can_add(&bot_id)?;
        let private_user = rpassword::prompt_password("唯一允许的企微私聊成员 userid（不回显）：")?;
        if !Settings::valid_id(&private_user) {
            return Err(crate::setup::error("成员 userid 格式无效。"));
        }
        let group = rpassword::prompt_password("额外允许该成员所在的群 chatid（留空仅私聊）：")?;
        let tools =
            rpassword::prompt_password("远程允许的现有宿主工具名（逗号分隔；留空为无工具）：")?;
        let origins =
            rpassword::prompt_password("允许下载图片的 HTTPS 来源（逗号分隔；留空不下载）：")?;
        let list = |value: &str| {
            if value.trim().is_empty() {
                Vec::new()
            } else {
                value
                    .split(',')
                    .map(|part| part.trim().to_owned())
                    .collect()
            }
        };
        let allowed_tools = list(&tools);
        let media_origins = list(&origins);
        let notify = rpassword::prompt_password(
            "允许在原会话主动通知长任务完成？（输入 notify 才开启；留空关闭）：",
        )?;
        let notify_completion = match notify.as_str() {
            "notify" => true,
            "" => false,
            _ => return Err(crate::setup::error("通知选项只能输入 notify 或留空。")),
        };
        let settings = Settings {
            version: 1,
            bot_id,
            secret: std::mem::take(&mut *secret),
            host_port,
            #[cfg(feature = "fixture")]
            fixture_peer: None,
            #[cfg(feature = "fixture")]
            fixture_media_peer: None,
            #[cfg(feature = "fixture")]
            fixture_media_ca: None,
            private_user,
            allowed_group: (!group.is_empty()).then_some(group),
            allowed_tools,
            notify_completion,
            media_origins,
        };
        settings.validate()?;
        let answer = rpassword::prompt_password(
            "仅连接获准的专用 Bot 和隔离 WeCode 实例，输入 approve 继续：",
        )?;
        if answer != "approve" {
            return Err(invalid("configuration not approved"));
        }
        Ok(settings)
    }

    pub fn enable_background(&self) -> io::Result<()> {
        // Validate only local settings; never connect or echo them from the command.
        drop(self.settings()?);
        self.mark_background()
    }

    pub(crate) fn mark_background(&self) -> io::Result<()> {
        let mut marker = tempfile::NamedTempFile::new_in(&self.0)?;
        marker.write_all(b"enabled-v1\n")?;
        marker.as_file().sync_all()?;
        marker
            .persist(self.0.join("background.enabled"))
            .map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    pub fn disable_background(&self) -> io::Result<()> {
        match fs::remove_file(self.0.join("background.enabled")) {
            Ok(()) => {
                #[cfg(unix)]
                File::open(&self.0)?.sync_all()?;
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn acquire_runner(&self) -> io::Result<File> {
        self.acquire_lock("runner.lock")
    }

    pub(crate) fn acquire_lock(&self, name: &str) -> io::Result<File> {
        let path = self.0.join(name);
        let file = match Self::open_regular(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut options = OpenOptions::new();
                options.write(true).read(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                match options.open(&path) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        Self::open_regular(&path)?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        if try_exclusive(&file)? {
            Ok(file)
        } else {
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "connection is already running or locked",
            ))
        }
    }

    fn running(&self) -> io::Result<bool> {
        match Self::open_regular(&self.0.join("runner.lock")) {
            Ok(file) => Ok(!try_exclusive(&file)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn background_enabled(&self) -> io::Result<bool> {
        Ok(
            match Self::open_regular(&self.0.join("background.enabled")) {
                Ok(marker) => {
                    let mut bytes = Vec::new();
                    marker.take(32).read_to_end(&mut bytes)?;
                    bytes == b"enabled-v1\n"
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            },
        )
    }

    pub fn configured(&self) -> io::Result<bool> {
        match Self::open_regular(&self.0.join(self.settings_name())) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn status(&self) -> io::Result<serde_json::Value> {
        let configured = self.configured()?;
        let running = self.running()?;
        let start_requested = self.background_enabled()?;
        let last_phase = self
            .read::<RunStatus>("run.json")?
            .map(|status| status.phase);
        let phase = match (running, last_phase) {
            (true, Some(phase)) => phase,
            (true, None) => Phase::Connecting,
            (false, Some(phase @ (Phase::Displaced | Phase::Unauthorized))) => phase,
            (false, _) => Phase::Offline,
        };
        Ok(
            serde_json::json!({ "configured":configured, "running":running, "phase":phase, "start_requested":start_requested }),
        )
    }

    pub fn report(&self, id: &str, phase: Phase) -> io::Result<()> {
        self.write(
            "run.json",
            &RunStatus {
                id: id.to_owned(),
                phase,
            },
        )
    }

    pub fn request_stop(&self) -> io::Result<bool> {
        if !self.running()? {
            return Ok(false);
        }
        let status: RunStatus = self
            .read("run.json")?
            .ok_or_else(|| invalid("runner is starting; retry status before stopping"))?;
        self.write("stop.json", &StopRequest { id: status.id })?;
        Ok(true)
    }

    pub fn stop_requested(&self, id: &str) -> io::Result<bool> {
        Ok(self
            .read::<StopRequest>("stop.json")?
            .is_some_and(|stop| stop.id == id))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn pairing_rejects_current_permissions_on_the_open_settings_descriptor() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let state = StateDir::open(root.path()).unwrap();
        state.write(SETTINGS, &"private synthetic bytes").unwrap();
        let file = state.open_settings_file().unwrap();
        let original = fs::read(state.path().join(SETTINGS)).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o640))
            .unwrap();
        assert_eq!(
            StateDir::private_settings_metadata(&file)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert!(state.open_settings_file().is_err());
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .unwrap();
        assert!(StateDir::private_settings_metadata(&file).is_ok());
        assert!(state.open_settings_file().is_ok());
        assert_eq!(fs::read(state.path().join(SETTINGS)).unwrap(), original);
    }
}

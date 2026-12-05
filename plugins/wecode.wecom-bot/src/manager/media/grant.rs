//! Private file-source authorizations. The shipped 0.1.11 author reads BOTH encodings,
//! but only writes an object, so its text-only edits cannot re-authorize PNG on upgrade.
//! A newly paired bot can retain its old host ticket. Pin the **non-secret** owner/project
//! record (never settings or credentials); even a byte-identical re-pair replaces it.
use crate::{config::StateDir, manager::workspace};
use serde::Deserialize;
use std::{fs, io};

const FILE_GRANT: &str = "input-file-origins-v1.json";
const PAIR_WITNESS: &str = "file-png-pairing.link";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyGrant {
    binding: String,
    origins: Vec<String>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum FileGrant {
    // Exact v2 order, backwards-readable by the old two-field struct.
    TextAndPng((String, Vec<String>)),
    TextOnly(LegacyGrant),
}
#[derive(Default)]
pub(crate) struct FilePolicy {
    pub(crate) origins: Vec<String>,
    pub(crate) png: bool,
}
impl StateDir {
    pub(crate) fn input_file_policy(&self, binding: &str) -> io::Result<FilePolicy> {
        let path = self.path().join(FILE_GRANT);
        let record = match open_pair(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FilePolicy::default()),
            Err(e) => return Err(e),
        };
        let (owner, origins, png) = match Self::decode_private::<FileGrant>(&record)? {
            FileGrant::TextOnly(g) => (g.binding, g.origins, false),
            FileGrant::TextAndPng((id, origins)) => (id, origins, self.has_pair_witness()),
        };
        Ok(
            if owner == binding
                && open_pair(&path).is_ok_and(|current| same_object(&current, &record))
            {
                FilePolicy { origins, png }
            } else {
                FilePolicy::default()
            },
        )
    }

    pub(super) fn save_file_policy(&self, binding: &str, origins: &[String]) -> io::Result<()> {
        // Called under the catalogue lock. Demote before replacing the grant so a
        // failed/partial write can never combine an old witness with new permission.
        self.clear_pair_witness()?;
        self.write(FILE_GRANT, &(binding, origins))?;
        if origins.is_empty() {
            return Ok(());
        }
        let pin = self.path().join(PAIR_WITNESS);
        let pair = self.path().join(workspace::RECORD);
        let stored = open_pair(&pair)?;
        // Both fixed names are inside the same 0700 bot directory. The original
        // handle stays open; a replaced file cannot reuse its inode while checked.
        let linked = fs::hard_link(&pair, &pin)
            .and_then(|()| open_pair(&pin))
            .is_ok_and(|f| same_object(&stored, &f) && self.has_pair_witness());
        if !linked {
            self.clear_pair_witness()?;
            return Err(io::Error::other(
                "文本来源已保存；无法确认当前配对，未启用 PNG 文件。",
            ));
        }
        fs::File::open(self.path())?.sync_all()
    }

    pub(in crate::manager) fn clear_file_policy(&self) -> io::Result<()> {
        self.clear_pair_witness()?;
        remove_if_present(self, FILE_GRANT)?;
        fs::File::open(self.path())?.sync_all()
    }
    fn clear_pair_witness(&self) -> io::Result<()> {
        remove_if_present(self, PAIR_WITNESS)
    }
    fn has_pair_witness(&self) -> bool {
        let pair = open_pair(&self.path().join(workspace::RECORD));
        let witness = open_pair(&self.path().join(PAIR_WITNESS));
        matches!((pair,witness),(Ok(a),Ok(b)) if same_object(&a,&b))
    }
}
#[cfg(unix)]
fn open_pair(path: &std::path::Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "pairing evidence is not a private regular file",
        ));
    }
    Ok(f)
}
#[cfg(not(unix))]
fn open_pair(_: &std::path::Path) -> io::Result<fs::File> {
    Err(io::Error::other("private native file pairing unavailable"))
}
fn remove_if_present(state: &StateDir, name: &str) -> io::Result<()> {
    match fs::remove_file(state.path().join(name)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
#[cfg(unix)]
fn same_object(a: &fs::File, b: &fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((a.metadata(), b.metadata()), (Ok(a), Ok(b)) if a.is_file() && b.is_file() && a.dev()==b.dev() && a.ino()==b.ino())
}
#[cfg(not(unix))]
fn same_object(_: &fs::File, _: &fs::File) -> bool {
    false
}

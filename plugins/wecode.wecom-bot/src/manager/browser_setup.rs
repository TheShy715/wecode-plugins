use super::{Manager, StateDir, rebind, setup, workspace};
use std::io;

impl Manager {
    pub fn setup_browser(&self) -> io::Result<()> {
        let _setup = self.0.acquire_lock("setup.lock")?;
        let offer = workspace::Offer::from_local_setup()?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(setup::browser::enroll(
                &self.0,
                None,
                |id| self.validate_add(id),
                |id, secret, owner| {
                    let settings = StateDir::paired(id, secret, owner, None)?;
                    self.add_local(settings, workspace::Permission::Paired(&offer))
                        .map(drop)
                },
            ))
    }

    pub(crate) fn setup_selected_browser(&self, action: &str, row: &str) -> io::Result<()> {
        if action != "replace_credentials"
            || std::env::var_os("WECODE_SELECTED_SETUP_READY").is_none()
        {
            return Err(super::pairing::changed());
        }
        let picked = self.selected_rebind(row)?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(setup::browser::enroll(
                &self.0,
                Some(setup::browser::Selected {
                    label: &picked.label,
                    owner: &picked.owner,
                }),
                |id| self.reserve_rebind(&picked, id),
                |id, secret, owner| {
                    self.commit_rebind(&picked, &id, &owner, secret, rebind::await_host_commit)
                },
            ))
    }
}

use super::{Manager, StateDir, setup, workspace};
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
                |id| self.validate_add(id),
                |id, secret, owner| {
                    let settings = StateDir::paired(id, secret, owner, None)?;
                    self.add_local(settings, workspace::Permission::Paired(&offer))
                        .map(drop)
                },
            ))
    }
}

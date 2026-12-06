//! The same selected pairing, on the operator's foreground tty rather than a browser.
use super::{error, pair_display, until_cancel};
use crate::{config::Settings, wire::Endpoint};
use std::{
    fs::File,
    io::{self, IsTerminal},
    os::fd::AsRawFd,
};
use zeroize::Zeroizing;

struct HiddenInput<'a> {
    tty: &'a File,
    original: libc::termios,
}

impl<'a> HiddenInput<'a> {
    fn new(tty: &'a File) -> io::Result<Self> {
        let mut original = std::mem::MaybeUninit::uninit();
        // This descriptor is the verified controlling tty, never the approval pipe.
        if unsafe { libc::tcgetattr(tty.as_raw_fd(), original.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let original = unsafe { original.assume_init() };
        let mut hidden = original;
        hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
        // Hide even a paste that arrives between writing the prompt and rpassword's read.
        if unsafe { libc::tcsetattr(tty.as_raw_fd(), libc::TCSAFLUSH, &hidden) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { tty, original })
    }
}

impl Drop for HiddenInput<'_> {
    fn drop(&mut self) {
        // The foreground App separately restores this tty after a killed author.
        unsafe { libc::tcsetattr(self.tty.as_raw_fd(), libc::TCSAFLUSH, &self.original) };
    }
}

pub(crate) fn replace_secret(
    endpoint: Endpoint,
    bot: &str,
    expected_owner: &str,
    reserve: impl FnOnce() -> io::Result<File>,
) -> io::Result<(Zeroizing<String>, String)> {
    // Standard input is solely the host's final approval pipe; never read a
    // human value from it. The pinned password reader uses the controlling tty.
    let tty = File::open("/dev/tty")?;
    if !tty.is_terminal() || !io::stderr().is_terminal() || !io::stdout().is_terminal() {
        return Err(error("需要本机的交互终端，未保存配置。"));
    }
    let _hidden = HiddenInput::new(&tty)?;
    let secret = Zeroizing::new(rpassword::prompt_password(
        "为刚才选中的机器人输入新 Secret（不回显）：",
    )?);
    if !Settings::valid_secret(&secret) {
        return Err(error("凭据格式无效，旧设置不变。"));
    }
    let owner = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(until_cancel(
            async {
                let held = reserve()?;
                pair_display(endpoint, bot, &secret, held, |code| {
                    eprintln!("请用原授权账号在企微私聊该机器人，发送以下一次性命令。不要分享此命令。\n{code}");
                })
                .await
            },
            tokio::signal::ctrl_c(),
        ))?;
    if owner != expected_owner {
        return Err(error("必须由原授权本人确认。旧设置不变。"));
    }
    // Tokio keeps its SIGINT handler after pairing. Its default action cannot
    // cancel a blocking line read; the tty reader handles Ctrl+C itself.
    let choice = Zeroizing::new(rpassword::prompt_password(
        "本人核对通过。输入 1 保存；其它输入或 Ctrl+C 取消：",
    )?);
    if choice.as_str() != "1" {
        return Err(error("已取消设置，未保存新配置。"));
    }
    Ok((secret, owner))
}

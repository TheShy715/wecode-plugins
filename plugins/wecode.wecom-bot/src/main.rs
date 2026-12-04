fn main() {
    if let Err(message) = wecode_wecom_bot::management::run() {
        eprintln!("wecode-wecom-bot: {message}");
        std::process::exit(1);
    }
}

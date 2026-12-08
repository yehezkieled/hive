//! `hive-desktop-net.exe`: the net helper (protocol.md section 10.7). Started only by the
//! `HiveDesktop` service, with its pipe to the supervisor as standard input and output and
//! a pipe for its log as standard error.

#[cfg(windows)]
#[allow(unsafe_code)]
mod win;

fn main() {
    let log = |line: &str| eprintln!("{line}");
    #[cfg(windows)]
    let code = {
        if let Err(why) = win::may_run() {
            eprintln!("hive-desktop-net: {why}; it is started by the HiveDesktop service only");
            std::process::exit(1);
        }
        hive_desktop_net::run(std::io::stdin(), std::io::stdout(), win::Handles, log).code()
    };
    #[cfg(not(windows))]
    let code = hive_desktop_net::run(std::io::stdin(), std::io::stdout(), NoMedia, log).code();
    std::process::exit(code);
}

/// Away from Windows there are no inherited handles to take.
#[cfg(not(windows))]
struct NoMedia;

#[cfg(not(windows))]
impl hive_desktop_net::Platform for NoMedia {
    fn media(&mut self, _: u64, _: u64) -> Option<hive_desktop_net::Media> {
        None
    }
}

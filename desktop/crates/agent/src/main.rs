//! `hive-desktop.exe`: the Windows agent (protocol.md section 10).
//!
//! One program, three roles: the `service` (the supervisor, LocalSystem in session 0), the
//! `session-helper` (SYSTEM, in the session that owns the screen) and the raised console
//! commands. The net helper is its own program, `hive-desktop-net.exe` (crate
//! `hive-desktop-net`, section 10.8). The rules live in the
//! portable crates `hive-desktop-supervisor`, `hive-desktop-session`, `hive-desktop-pipe`
//! and `hive-desktop-audit`; `src/win/` only carries them out on Windows.
//!
//! On other systems only `version` runs.

// Used by the Windows layer; on other systems only by the tests.
#[cfg_attr(not(windows), allow(dead_code))]
mod cli;
#[cfg_attr(not(windows), allow(dead_code))]
mod diag;
#[cfg_attr(not(windows), allow(dead_code))]
mod elevate;
#[cfg_attr(not(windows), allow(dead_code))]
mod paths;
#[cfg_attr(not(windows), allow(dead_code))]
mod picture;
#[cfg_attr(not(windows), allow(dead_code))]
mod queued;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match cli::parse(&args) {
        Ok(cli::Command::Version) => {
            println!("hive-desktop {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Ok(command) => run(command),
        Err(usage) => {
            eprintln!("{usage}");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(windows)]
fn run(command: cli::Command) -> i32 {
    win::run(command)
}

#[cfg(not(windows))]
fn run(_: cli::Command) -> i32 {
    eprintln!("hive-desktop: this command runs on Windows only");
    1
}

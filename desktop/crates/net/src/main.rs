//! `hive-desktop-net.exe`: the net helper (protocol.md section 10.7). Started only by the
//! `HiveDesktop` service, with its pipe to the supervisor as standard input and output, a
//! pipe for its log as standard error, and the two ends of its media pipe named on its
//! command line: `hive-desktop-net.exe --media <video> <feedback>`.

#[cfg(windows)]
#[allow(unsafe_code)]
mod win;

/// The media pipe's handle values from the arguments after the program's name: none, or
/// exactly `--media <video> <feedback>` in decimal.
fn media_args(args: &[String]) -> Result<Option<(u64, u64)>, &'static str> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        [] => Ok(None),
        ["--media", video, feedback] => match (video.parse(), feedback.parse()) {
            (Ok(v), Ok(f)) if v != 0 && f != 0 && v != f => Ok(Some((v, f))),
            _ => Err("the media handles are not two different numbers"),
        },
        _ => Err("usage: hive-desktop-net.exe [--media <video> <feedback>]"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let media = match media_args(&args) {
        Ok(m) => m,
        Err(why) => {
            eprintln!("hive-desktop-net: {why}");
            std::process::exit(2);
        }
    };
    let log = |line: &str| eprintln!("{line}");
    #[cfg(windows)]
    let code = {
        if let Err(why) = win::may_run() {
            eprintln!("hive-desktop-net: {why}; it is started by the HiveDesktop service only");
            std::process::exit(1);
        }
        let media = match media.map(|(v, f)| win::media(v, f)) {
            Some(None) => {
                eprintln!("hive-desktop-net: the media handles are not this process's");
                std::process::exit(1);
            }
            Some(m) => m,
            None => None,
        };
        hive_desktop_net::run(std::io::stdin(), std::io::stdout(), media, log).code()
    };
    // Away from Windows there are no inherited handles to take: no picture.
    #[cfg(not(windows))]
    let code = {
        let _ = media;
        hive_desktop_net::run(std::io::stdin(), std::io::stdout(), None, log).code()
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::media_args;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_command_line_is_nothing_or_two_media_handles() {
        assert_eq!(media_args(&args(&[])), Ok(None));
        assert_eq!(
            media_args(&args(&["--media", "1234", "1240"])),
            Ok(Some((1234, 1240)))
        );
        for bad in [
            &["--media", "12"][..],
            &["--media", "12", "12"],
            &["--media", "0", "12"],
            &["--media", "x", "12"],
            &["--media", "-1", "12"],
            &["net-helper"],
            &["--media", "1", "2", "3"],
        ] {
            assert!(media_args(&args(bad)).is_err(), "{bad:?}");
        }
    }
}

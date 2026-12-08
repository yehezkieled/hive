//! `hive-desktop-test-agent`: the Linux test agent.
//!
//! ```text
//! hive-desktop-test-agent <config.json>       serve the test picture
//! hive-desktop-test-agent new-key <path>      write a new 32-byte key file (identity or
//!                                             pairing) and print the identity's public key
//! ```

#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use hive_desktop_desklink::{KeyProver, Report};
use hive_desktop_keys::IdentityKey;
use hive_desktop_rtc::udp::Pump;
use hive_desktop_test_agent::agent::{Settings, TestAgent};
use hive_desktop_test_agent::config;
use hive_desktop_test_agent::encode::OpenH264;

type Offer = (String, mpsc::Sender<Result<String, &'static str>>);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, path] if cmd == "new-key" => new_key(Path::new(path)),
        [path] => serve(Path::new(path)),
        _ => Err("usage: hive-desktop-test-agent <config.json> | new-key <path>".into()),
    };
    if let Err(e) = result {
        eprintln!("hive-desktop-test-agent: {e}");
        std::process::exit(1);
    }
}

fn new_key(path: &Path) -> Result<(), String> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let key = IdentityKey::generate().map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writeln!(file, "{}", hex::encode(key.to_bytes().as_slice())).map_err(|e| e.to_string())?;
    println!("{}", hex::encode(key.public()));
    Ok(())
}

fn serve(path: &Path) -> Result<(), String> {
    let config = config::load(path)?;
    let identity = IdentityKey::from_bytes(&config.identity_key).map_err(|e| e.to_string())?;
    println!("identity {}", hex::encode(identity.public()));
    #[cfg(feature = "insecure-dev")]
    println!("insecure-dev: DEV_ASSERT is accepted in place of a passkey");

    let mut pump = Pump::bind(config.address).map_err(|e| format!("{}: {e}", config.address))?;
    let mut settings = Settings::new(pump.local_addr(), &config.origin, config.devices.clone());
    settings.desktop = config.desktop;
    settings.max_decode_pixels = config.max_decode_pixels;
    let mut agent = TestAgent::new(
        settings,
        identity,
        Box::new(OpenH264::new()),
        Instant::now(),
    );
    println!("listening on udp {}", pump.local_addr());

    let stop = Arc::new(AtomicBool::new(false));
    let (offers_tx, offers) = mpsc::channel::<Offer>();
    let link = config.desk.clone().map(|desk| {
        let stop = stop.clone();
        std::thread::spawn(move || {
            hive_desktop_desklink::run(
                desk.address,
                KeyProver::new(desk.pairing_key),
                |sdp| {
                    let (tx, rx) = mpsc::channel();
                    offers_tx.send((sdp.to_string(), tx)).map_err(|_| "off")?;
                    rx.recv_timeout(Duration::from_secs(5))
                        .map_err(|_| "busy")?
                },
                |r| match r {
                    Report::Up => println!("desk link up"),
                    Report::Down(why) => println!("desk link down: {why}"),
                },
                || stop.load(Ordering::Relaxed),
            );
        })
    });
    if link.is_none() {
        println!("no desk link in the file: nothing will send offers");
    }

    let mut drops = agent.transport().drops();
    let mut drops_at = Instant::now();
    loop {
        while let Ok((sdp, reply)) = offers.try_recv() {
            let answer = agent.offer(Instant::now(), &sdp).map_err(|e| {
                println!("offer refused: {e}");
                e.word()
            });
            let _ = reply.send(answer);
        }
        pump.pump(&mut agent, Instant::now() + Duration::from_millis(20))
            .map_err(|e| e.to_string())?;
        while let Some(line) = agent.poll_log() {
            println!("{line}");
        }
        // What the transport dropped unread, at most once a second: the first thing to look
        // at when a device's packets do not seem to arrive.
        if drops_at.elapsed() >= Duration::from_secs(1) && agent.transport().drops() != drops {
            drops = agent.transport().drops();
            drops_at = Instant::now();
            let from = drops
                .last_not_allowed
                .map_or(String::new(), |ip| format!(" (latest from {ip})"));
            println!(
                "dropped so far: not-allowed={}{from} oversize={} unclaimed={}",
                drops.not_allowed, drops.oversize, drops.unclaimed
            );
        }
    }
}

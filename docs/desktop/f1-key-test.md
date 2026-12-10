# F1: can the net helper make its DTLS certificate at Low integrity?

A one-minute test for the PC, before the first install. Not normative: it settles one
`[UNSURE]` of the security read and changes nothing on the PC.

## The question

The net helper runs as a cut-down `LOCAL SERVICE` at Low integrity
([protocol.md, section 10.8](protocol.md#108-the-net-helpers-rights)). If it cannot make
its DTLS certificate, str0m's `RtcConfig::build` panics in the net helper and no session
ever opens.

`crates/rtc` first built str0m on Windows with its Windows crypto backend
(`str0m-wincrypto`), which creates a persisted CNG key for each certificate. On 11 Dec the
test below, run on the PC against that backend, printed control `Medium`, cert made; test
copy `Low`, cert FAILED: **F1 was real**. The fix is in: `crates/rtc` now builds str0m with
its `rust-crypto` backend on every platform, which makes the key in the process's own
memory and asks Windows for no key store. The test is run again on the fixed build.

The test runs a small probe twice in the captain's own session, not raised: once as it
is (Medium), and once from a copy marked Low, which Windows then starts at Low. Each run
says its integrity level and whether it could make the certificate.

## The probe

A standalone program, built outside the workspace against the same str0m version and
features as `crates/rtc` (the `rust-crypto` backend, on Windows too), pinned to the
versions in `desktop/Cargo.lock`. It prints `integrity: <Low|Medium|High|System>`, read
from its own token, then asks str0m's crypto provider for a certificate: `cert: made (<n>
bytes)` and exit code 0, or `cert: FAILED` and exit code 1. The key lives only in the
probe's memory.

`Cargo.toml`:

```toml
[package]
name = "f1-probe"
version = "0.0.0"
edition = "2024"

[dependencies]
str0m = { version = "=0.26.0", default-features = false, features = ["rust-crypto"] }

[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61.2", features = [
    "Win32_Foundation",
    "Win32_Security",
    "Win32_System_Threading",
] }
```

`src/main.rs`:

```rust
//! Says this process's integrity level, then whether str0m can make a DTLS certificate.

#[cfg(windows)]
fn integrity() -> &'static str {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = null_mut();
    // Room for the label and its SID, aligned for the label.
    let mut label = [0u64; 16];
    let mut size = 0u32;
    // SAFETY: the pseudo-handle needs no closing; every out pointer is valid; the buffer's
    // size is given exactly; on success it holds a TOKEN_MANDATORY_LABEL whose SID has at
    // least one sub-authority, the last of which is the integrity level.
    let level = unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0
            || GetTokenInformation(
                token,
                TokenIntegrityLevel,
                label.as_mut_ptr().cast(),
                size_of_val(&label) as u32,
                &mut size,
            ) == 0
        {
            return "unknown";
        }
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        *GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1)
    };
    match level {
        0x1000..0x2000 => "Low",
        0x2000..0x3000 => "Medium",
        0x3000..0x4000 => "High",
        0x4000..0x5000 => "System",
        _ => "unknown",
    }
}

#[cfg(not(windows))]
fn integrity() -> &'static str {
    "unknown"
}

fn main() {
    println!("integrity: {}", integrity());
    let made = std::panic::catch_unwind(|| {
        str0m::crypto::from_feature_flags()
            .dtls_provider
            .generate_certificate()
    });
    match made {
        Ok(Some(cert)) => println!("cert: made ({} bytes)", cert.certificate.len()),
        _ => {
            println!("cert: FAILED");
            std::process::exit(1);
        }
    }
}
```

Build it on the build host, as the agent is built (decision D5):

```
cargo xwin build --release --target x86_64-pc-windows-msvc
```

Note the SHA-256 of `target/x86_64-pc-windows-msvc/release/f1-probe.exe` and bring the
program to the PC.

## The steps

In an ordinary PowerShell, not raised. No install, no prompt. `<probe>` is where
`f1-probe.exe` was put, `<sha256>` the hash noted at the build, `<folder>` a new folder
of the captain's own, such as one under his Documents.

```powershell
# 1. The program is the one that was built.
(Get-FileHash <probe> -Algorithm SHA256).Hash -eq '<sha256>'      # True

# 2. Two copies: a control and the test copy.
New-Item -ItemType Directory <folder> | Out-Null
Copy-Item <probe> <folder>\control.exe
Copy-Item <probe> <folder>\low.exe

# 3. Mark the test copy Low: Windows then starts it at Low integrity.
icacls <folder>\low.exe /setintegritylevel low

# 4. Run the control, then the test copy.
& <folder>\control.exe
& <folder>\low.exe

# 5. Clean up.
Remove-Item -Recurse <folder>
```

## The verdict

One line, from the two runs:

| What the runs printed | Verdict |
|---|---|
| The control is not `integrity: Medium`, or did not print `cert: made` | **FAIL: the test did not work.** Nothing is learnt about F1. |
| The test copy is not `integrity: Low` | **FAIL: the test did not work.** Nothing is learnt about F1. |
| The test copy printed `integrity: Low` and `cert: made` | **PASS.** F1 is not a problem. |
| Otherwise: the test copy printed `integrity: Low` and `cert: FAILED` | **FAIL: F1 is real.** |

F1 was real with `wincrypto` (11 Dec). The fix, now in: `desktop/crates/rtc/Cargo.toml`
builds str0m with the feature `rust-crypto` on Windows too, in place of `wincrypto`, and
no crate in the workspace pulls `str0m-wincrypto` any more. On the fixed build, **FAIL: F1
is real** means the fix did not work: stop the install.

A pass here is not the proof. The probe runs as the captain at Low; the net helper runs
as the restricted `LOCAL SERVICE` at Low, with another profile and no privileges. The
real proof is the first install: a session that opens. Nearer to it than this test, the
install rehearsal in CI (`deploy/windows/README.md`, phase 6) answers an offer with the
net helper's own token and job, as `LOCAL SERVICE` at Low, in the test program rather
than in `hive-desktop-net.exe`.

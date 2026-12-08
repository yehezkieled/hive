//! Where the agent's files are (protocol.md section 10.3). The folders and their access
//! rules are the installer's; the file names inside them are this crate's choice.

/// The program's own folder: helpers are started only from here.
pub const PROGRAM_DIR: &str = r"C:\Program Files\Hive\Desktop";
/// The net helper's program: the packet filters apply to it alone
/// (protocol.md, Tailscale and the packet filters).
pub const NET_PROGRAM: &str = r"C:\Program Files\Hive\Desktop\hive-desktop-net.exe";
/// The settings.
pub const SETTINGS: &str = r"C:\ProgramData\HiveDesktop\config\settings.json";
/// The enrolled devices.
pub const DEVICES: &str = r"C:\ProgramData\HiveDesktop\devices\devices.json";
/// The `off` marker: present means off.
pub const OFF_MARKER: &str = r"C:\ProgramData\HiveDesktop\devices\off";
/// The agent identity private key: 64 hex digits.
pub const IDENTITY_KEY: &str = r"C:\ProgramData\HiveDesktop\secret\identity.key";
/// The pairing key: 64 hex digits.
pub const PAIRING_KEY: &str = r"C:\ProgramData\HiveDesktop\pairing\pairing.key";
/// The public status file.
pub const STATUS: &str = r"C:\ProgramData\HiveDesktop\public\status.json";
/// The audit log.
pub const AUDIT_LOG: &str = r"C:\ProgramData\HiveDesktop\audit.log";
/// The diagnostic log: what failed, for the first runs (SYSTEM and administrators only).
pub const DIAG_LOG: &str = r"C:\ProgramData\HiveDesktop\diag.log";
/// The session helper's diagnostic log: the picture and the desktops, never input or
/// anything from the screen. Administrators and SYSTEM only.
pub const SESSION_LOG: &str = r"C:\ProgramData\HiveDesktop\session-helper.log";
/// The log before the last one, kept when it grows past its size.
pub const SESSION_LOG_OLD: &str = r"C:\ProgramData\HiveDesktop\session-helper.old.log";
/// The raised console's pipe.
pub const CONSOLE_PIPE: &str = r"\\.\pipe\HiveDesktop.console";
/// The service's name.
pub const SERVICE: &str = "HiveDesktop";
/// The Event Log source.
pub const EVENT_SOURCE: &str = "HiveDesktop";

/// Reads a key file's text: 64 hex digits, surrounding white space allowed.
pub fn key_from_text(text: &str) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    hex::decode_to_slice(text.trim(), &mut key).map_err(|e| e.to_string())?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_files_are_64_hex_digits() {
        assert_eq!(
            key_from_text(&format!("{}\r\n", "ab".repeat(32))),
            Ok([0xAB; 32])
        );
        assert!(key_from_text(&"ab".repeat(31)).is_err());
        assert!(key_from_text("zz").is_err());
    }

    /// The installer (deploy/windows/HiveDesktop.ps1), run in PowerShell, lays out the
    /// files this agent reads, with the audit crate's access rules. Skipped where
    /// PowerShell (`pwsh`) is not installed.
    #[test]
    fn the_installer_lays_out_what_the_agent_reads() {
        use hive_desktop_audit::acl::{ADMIN_ONLY, PUBLIC, SECRET, pairing_sddl};
        const SID: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../deploy/windows/HiveDesktop.ps1"
        )
        .replace('\'', "''");
        let command = format!(
            ". '{script}'; $l = Get-HiveDesktopLayout; $f = Get-HiveDesktopFolderSddl '{SID}'; \
             $l.Service; $l.EventSource; $l.ProgramDir; $l.NetExe; $l.Settings; $l.IdentityKey; \
             $l.PairingKey; $l.Status; $l.OffMarker; $l.AuditLog; \
             $f['config']; $f['devices']; $f['secret']; $f['public']; $f['pairing']"
        );
        let out = match std::process::Command::new("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-Command", &command])
            .output()
        {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipped: pwsh is not installed");
                return;
            }
            Err(e) => panic!("pwsh: {e}"),
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let pairing = pairing_sddl(SID).unwrap();
        assert_eq!(
            stdout.lines().collect::<Vec<_>>(),
            [
                SERVICE,
                EVENT_SOURCE,
                PROGRAM_DIR,
                NET_PROGRAM,
                SETTINGS,
                IDENTITY_KEY,
                PAIRING_KEY,
                STATUS,
                OFF_MARKER,
                AUDIT_LOG,
                ADMIN_ONLY,
                ADMIN_ONLY,
                SECRET,
                PUBLIC,
                pairing.as_str(),
            ]
        );
    }
}

//! The access lists of protocol.md section 10.3, as SDDL strings the Windows layer and
//! the installer apply. Every one is protected (`P`): it inherits nothing from its folder,
//! so an access entry on `C:\ProgramData` cannot widen it.
//!
//! Rights: `FA` all file access, `FR` file read. Principals: `SY` LocalSystem, `BA` the
//! built-in Administrators group, and the captain's account by its SID.

/// `C:\ProgramData\HiveDesktop\config\` and `devices\`: SYSTEM and administrators only.
pub const ADMIN_ONLY: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// `C:\ProgramData\HiveDesktop\secret\`: written by SYSTEM only; read by SYSTEM and
/// administrators.
pub const SECRET: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FR;;;BA)";

/// `C:\ProgramData\HiveDesktop\public\`: written by SYSTEM and administrators, read by
/// everyone (`WD`).
pub const PUBLIC: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;WD)";

/// Why a SID was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadSid;

impl std::fmt::Display for BadSid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a user account SID")
    }
}

impl std::error::Error for BadSid {}

/// Checks that `sid` is a plain account SID in string form, `S-1-5-21-…` with only
/// digits between the dashes, so it cannot change the meaning of an SDDL string.
pub fn check_user_sid(sid: &str) -> Result<(), BadSid> {
    let rest = sid.strip_prefix("S-1-5-21-").ok_or(BadSid)?;
    let parts: Vec<&str> = rest.split('-').collect();
    // Three domain or machine numbers and the account's RID.
    if parts.len() != 4 || sid.len() > 184 {
        return Err(BadSid);
    }
    for p in parts {
        if p.is_empty() || p.len() > 10 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BadSid);
        }
        if p.parse::<u32>().is_err() {
            return Err(BadSid);
        }
    }
    Ok(())
}

/// The audit log's access list: written by SYSTEM and administrators; read by SYSTEM,
/// administrators and the captain's account; no other account, including the net
/// helper's, can read it (section 10.3).
pub fn audit_log_sddl(captain_sid: &str) -> Result<String, BadSid> {
    check_user_sid(captain_sid)?;
    Ok(format!(
        "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;{captain_sid})"
    ))
}

/// `C:\ProgramData\HiveDesktop\pairing\`: written by SYSTEM and administrators; read by
/// them and the captain's account, not by the net helper's account.
pub fn pairing_sddl(captain_sid: &str) -> Result<String, BadSid> {
    check_user_sid(captain_sid)?;
    Ok(format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;{captain_sid})"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";

    #[test]
    fn the_audit_log_is_read_by_three_and_written_by_two() {
        let sddl = audit_log_sddl(SID).unwrap();
        assert_eq!(sddl, format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;{SID})"));
        // Write rights only for SYSTEM and administrators.
        assert_eq!(sddl.matches(";FA;").count(), 2);
        // Nothing for everyone, users, or authenticated users.
        for group in [";WD)", ";BU)", ";AU)", ";IU)"] {
            assert!(!sddl.contains(group), "{group}");
        }
    }

    #[test]
    fn only_plain_account_sids_are_accepted() {
        assert!(check_user_sid(SID).is_ok());
        for bad in [
            "",
            "S-1-1-0",
            "S-1-5-18",
            "S-1-5-21-1-2-3",
            "S-1-5-21-1-2-3-4-5",
            "S-1-5-21-1-2-3-4)(A;;FA;;;WD",
            "S-1-5-21-1-2-3-x",
            "S-1-5-21-1-2-3-99999999999",
        ] {
            assert_eq!(check_user_sid(bad), Err(BadSid), "{bad}");
            assert!(audit_log_sddl(bad).is_err());
        }
    }

    #[test]
    fn folder_lists_are_protected() {
        for sddl in [ADMIN_ONLY, SECRET, PUBLIC, &pairing_sddl(SID).unwrap()] {
            assert!(sddl.starts_with("D:P("), "{sddl}");
        }
        assert!(!SECRET.contains(";FA;;;BA)"));
    }
}

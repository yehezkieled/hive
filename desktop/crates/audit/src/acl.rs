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

    /// One access entry of an SDDL access list.
    #[derive(Debug, PartialEq, Eq)]
    struct Ace {
        allow: bool,
        inherited_by_children: bool,
        rights: String,
        trustee: String,
    }

    /// Reads an SDDL access list into whether it is protected and its entries.
    fn read(sddl: &str) -> (bool, Vec<Ace>) {
        let dacl = sddl.strip_prefix("D:").expect("an access list");
        let (flags, entries) = dacl.split_at(dacl.find('(').expect("an entry"));
        let aces = entries
            .strip_suffix(')')
            .expect("a closed entry")
            .split(')')
            .map(|entry| {
                let fields: Vec<&str> = entry
                    .strip_prefix('(')
                    .expect("an opened entry")
                    .split(';')
                    .collect();
                let [kind, flags, rights, "", "", trustee] = fields[..] else {
                    panic!("{entry}");
                };
                assert!(flags.is_empty() || flags == "OICI", "{entry}");
                Ace {
                    allow: kind == "A",
                    inherited_by_children: flags == "OICI",
                    rights: rights.into(),
                    trustee: trustee.into(),
                }
            })
            .collect();
        (flags == "P", aces)
    }

    /// Who an access list lets write and who it lets read, when every entry allows.
    fn writers_and_readers(aces: &[Ace]) -> (Vec<&str>, Vec<&str>) {
        let mut writers = Vec::new();
        let mut readers = Vec::new();
        for ace in aces {
            assert!(ace.allow, "{ace:?}");
            match ace.rights.as_str() {
                "FA" => {
                    writers.push(ace.trustee.as_str());
                    readers.push(ace.trustee.as_str());
                }
                "FR" => readers.push(ace.trustee.as_str()),
                other => panic!("a right this module does not use: {other}"),
            }
        }
        (writers, readers)
    }

    #[test]
    fn the_audit_log_is_read_by_three_and_written_by_two() {
        let (protected, aces) = read(&audit_log_sddl(SID).unwrap());
        assert!(protected);
        assert!(aces.iter().all(|a| !a.inherited_by_children));
        let (writers, readers) = writers_and_readers(&aces);
        assert_eq!(writers, ["SY", "BA"]);
        assert_eq!(readers, ["SY", "BA", SID]);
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
    fn folder_lists_are_protected_and_grant_what_section_10_3_says() {
        let pairing = pairing_sddl(SID).unwrap();
        for (sddl, writers, readers) in [
            (ADMIN_ONLY, vec!["SY", "BA"], vec!["SY", "BA"]),
            (SECRET, vec!["SY"], vec!["SY", "BA"]),
            (PUBLIC, vec!["SY", "BA"], vec!["SY", "BA", "WD"]),
            (&pairing, vec!["SY", "BA"], vec!["SY", "BA", SID]),
        ] {
            let (protected, aces) = read(sddl);
            assert!(protected, "{sddl}");
            assert!(aces.iter().all(|a| a.inherited_by_children), "{sddl}");
            assert_eq!(writers_and_readers(&aces), (writers, readers), "{sddl}");
        }
    }
}

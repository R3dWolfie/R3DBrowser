//! The name and the rights of the pipe that agents reach the Windows version by. Here, and not
//! beside the code that opens it, so that they are tested wherever the tests run.
use std::hash::{DefaultHasher, Hash, Hasher};

/// Whether a text is a user's identifier as Windows writes it, such as "S-1-5-21-1-2-3-1001".
fn is_sid(sid: &str) -> bool {
    let mut parts = sid.split('-');
    parts.next() == Some("S") && parts.clone().count() >= 3 && parts.all(|part| !part.is_empty() && part.len() <= 20 && part.bytes().all(|b| b.is_ascii_digit()))
}

/// The pipe of one user's browser with one data folder. Pipes have one list of names for the
/// whole computer, so the user is part of the name, and so is the folder, as each folder has a
/// browser of its own. The adapter and the browser are the same program and find the same name.
pub fn name(sid: &str, data: &str) -> Option<String> {
    let mut hash = DefaultHasher::new();
    data.to_lowercase().hash(&mut hash);
    is_sid(sid).then(|| format!(r"\\.\pipe\r3dbrowser-agent-{sid}-{:016x}", hash.finish()))
}

/// Who may open the pipe, as Windows reads it (SDDL). It belongs to the user (O), which is what
/// the adapter checks before it trusts the other end. Nobody who came over the network may do
/// anything with it (NU), the user alone may read and write (FRFW), and nobody else is named: a
/// process in an app container, as our own page processes are, is let in only where its
/// container or all of them are named, so it is not. Below medium integrity nothing may be read
/// or written (ML, NR and NW), which keeps out what the user runs at low integrity.
pub fn security(sid: &str) -> Option<String> {
    is_sid(sid).then(|| format!("O:{sid}D:P(D;;GA;;;NU)(A;;FRFW;;;{sid})S:(ML;;NWNRNX;;;ME)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";

    #[test]
    fn each_user_and_data_folder_has_a_pipe_of_its_own() {
        let name = |sid, data| name(sid, data).unwrap();
        let ours = name(USER, r"C:\Users\A\AppData\Local\R3DBrowser");
        assert!(ours.starts_with(&format!(r"\\.\pipe\r3dbrowser-agent-{USER}-")));
        assert!(ours.len() < 256, "Windows allows a pipe's name 256 characters");
        assert_eq!(ours, name(USER, r"c:\users\a\appdata\local\r3dbrowser"));
        assert_ne!(ours, name(USER, r"C:\Temp\test"));
        assert_ne!(ours, name("S-1-5-21-1-2-3-1002", r"C:\Users\A\AppData\Local\R3DBrowser"));
    }

    #[test]
    fn only_the_user_at_medium_integrity_is_let_in() {
        let rights = security(USER).unwrap();
        assert_eq!(rights, format!("O:{USER}D:P(D;;GA;;;NU)(A;;FRFW;;;{USER})S:(ML;;NWNRNX;;;ME)"));
        // One entry that allows, and it names the user: not everyone (WD), not the app containers
        // (AC), not the users of the computer (BU, AU), not a session's logon.
        assert_eq!(rights.matches("(A;").count(), 1);
        for other in ["WD", "AC", "BU", "AU", "IU", "S-1-15-2"] {
            assert!(!rights.contains(&format!(";;;{other})")), "{other}");
        }
        // The list is not added to by what the folder of pipes would hand down.
        assert!(rights.contains("D:P("));
    }

    #[test]
    fn nothing_but_an_identifier_gets_into_the_name_or_the_rights() {
        for odd in ["", "S", "S-1", "S-1-", "WD", "S-1-5-21)(A;;GA;;;WD", "S-1-5-x", r"S-1-5\..\pipe", "s-1-5-18", "S-1-5-18 "] {
            assert!(name(odd, "data").is_none() && security(odd).is_none(), "{odd:?}");
        }
        assert!(security("S-1-5-18").is_some());
    }
}

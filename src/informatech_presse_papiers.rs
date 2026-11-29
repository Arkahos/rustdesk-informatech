//! InformaTech (S-098b, Adrien 29/11 « Ligne dans la pastille du Hub »): the client must see, where he looks, that
//! the technician can copy from this PC's clipboard. In the Hub flow the connection manager window is not on screen,
//! so the `--server` service publishes the state and the client's Hub pill shows it.
//!
//! - `HKLM\SOFTWARE\InformaTech\OPMD-presse-papiers`: `etat` = `ouvert` | `ferme`, `t` = seconds since 1970 UTC of the
//!   last write. Created by the SYSTEM service under HKLM\SOFTWARE with that hive's inherited rights (SYSTEM and
//!   Administrators full, BUILTIN\Users read only), like the connection log's state key: a standard user reads it and
//!   cannot forge it.
//! - `ouvert` while at least one connection has the clipboard gate open (`can_sub_clipboard_service`), `ferme`
//!   otherwise. A connection leaves the set when it closes.
//! - The Hub shows the line only for `ouvert` written after the current session's `--cm` started: a value left by an
//!   engine that stopped never vouches for a later session. Anything else during a session reads as unknown and the
//!   pill shows a neutral line (over-informing is the safe side: the line is information, not the gate itself).
//! - Best effort: a failed write is logged once per change and never touches the session.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::BTreeSet;
use std::sync::Mutex;

/// Pinned with the Hub (`distant.rs`).
pub(crate) const CLE: &str = r"SOFTWARE\InformaTech\OPMD-presse-papiers";
pub(crate) const OUVERT: &str = "ouvert";
pub(crate) const FERME: &str = "ferme";

static OUVERTS: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

/// The set after `conn_id`'s gate became `ouvert`, and the word to publish.
pub(crate) fn appliquer(ouverts: &mut BTreeSet<i32>, conn_id: i32, ouvert: bool) -> &'static str {
    if ouvert {
        ouverts.insert(conn_id);
    } else {
        ouverts.remove(&conn_id);
    }
    if ouverts.is_empty() {
        FERME
    } else {
        OUVERT
    }
}

// Every write happens while OUVERTS is held (Argos 29/11): two connections never publish out of order, so the last
// value written is always the current set's. `ecrire` takes no other lock but the logger's.
// A poisoned lock is taken anyway: `retirer` runs from AuthedConnID::drop, and a panic while unwinding would abort
// the SYSTEM service (Scylla 29/11).

/// `conn_id`'s clipboard gate is now `ouvert` (or not): the published state follows.
pub(crate) fn publier(conn_id: i32, ouvert: bool) {
    let mut ouverts = OUVERTS.lock().unwrap_or_else(|e| e.into_inner());
    let mot = appliquer(&mut ouverts, conn_id, ouvert);
    ecrire(mot);
}

/// The service starts: no connection has the gate open (Scylla 29/11).
pub(crate) fn demarrer() {
    let mut ouverts = OUVERTS.lock().unwrap_or_else(|e| e.into_inner());
    ouverts.clear();
    ecrire(FERME);
}

/// `conn_id` closed.
pub(crate) fn retirer(conn_id: i32) {
    let mut ouverts = OUVERTS.lock().unwrap_or_else(|e| e.into_inner());
    if !ouverts.contains(&conn_id) {
        return;
    }
    let mot = appliquer(&mut ouverts, conn_id, false);
    ecrire(mot);
}

#[cfg(windows)]
fn ecrire(mot: &'static str) {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let ecrit = RegKey::predef(HKEY_LOCAL_MACHINE).create_subkey(CLE).and_then(|(cle, _)| {
        cle.set_value("etat", &mot)?;
        cle.set_value("t", &t)
    });
    if ecrit.is_err() {
        hbb_common::log::warn!("informatech clipboard state: could not be published");
    }
}

#[cfg(not(windows))]
fn ecrire(_mot: &'static str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_while_any_connection_has_the_gate_open() {
        let mut s = BTreeSet::new();
        assert_eq!(appliquer(&mut s, 3, true), OUVERT);
        assert_eq!(appliquer(&mut s, 4, true), OUVERT);
        assert_eq!(appliquer(&mut s, 3, false), OUVERT);
        assert_eq!(appliquer(&mut s, 4, false), FERME);
        assert_eq!(appliquer(&mut s, 5, false), FERME);
    }

    /// Scylla 29/11: two connections, the gate open on one; the other closes → still open; the last one → closed.
    #[test]
    fn a_closing_connection_only_removes_itself() {
        let mut s = BTreeSet::new();
        assert_eq!(appliquer(&mut s, 7, true), OUVERT);
        assert_eq!(appliquer(&mut s, 8, false), OUVERT, "the other connection's close");
        assert_eq!(appliquer(&mut s, 7, false), FERME, "the last open connection drops");
    }

    /// Every Login and every gate change writes a fresh `t`, even when the word does not change (Scylla 29/11: a
    /// second connection starting while the first keeps the gate open must not leave a value older than its --cm).
    #[test]
    fn every_publication_writes() {
        let src = include_str!("informatech_presse_papiers.rs");
        let publier = &src[src.find("pub(crate) fn publier(").unwrap()..src.find("/// The service starts").unwrap()];
        assert!(publier.contains("ecrire(mot);") && !publier.contains("if "));
    }

    /// Argos 29/11: each function writes while it holds the set's lock (one guard, kept to the end of the function).
    #[test]
    fn writes_happen_under_the_lock() {
        let src = include_str!("informatech_presse_papiers.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        for f in ["pub(crate) fn publier(", "pub(crate) fn demarrer(", "pub(crate) fn retirer("] {
            let debut = code.find(f).unwrap_or_else(|| panic!("{f}"));
            let corps = &code[debut..debut + code[debut..].find("\n}").unwrap()];
            let garde = corps.find("let mut ouverts = OUVERTS.lock().unwrap_or_else(|e| e.into_inner());").unwrap_or_else(|| panic!("{f}: guard"));
            let ecrit = corps.find("ecrire(").unwrap_or_else(|| panic!("{f}: write"));
            assert!(garde < ecrit, "{f}");
            assert!(!corps.contains("drop(") && !corps.contains("= {"), "{f}: the guard must live until the write");
        }
    }
}

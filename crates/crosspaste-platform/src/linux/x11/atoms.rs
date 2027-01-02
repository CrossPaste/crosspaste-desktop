//! X11 clipboard atom interning and target-name resolution helpers.

use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

pub(super) struct X11Atoms {
    pub(super) clipboard: Atom,
    pub(super) targets: Atom,
    pub(super) multiple: Atom,
    pub(super) timestamp: Atom,
    pub(super) incr: Atom,
    pub(super) atom_pair: Atom,
    pub(super) server_timestamp_prop: Atom,
}

impl X11Atoms {
    pub(super) fn intern(conn: &RustConnection) -> Option<Self> {
        let clipboard = intern_atom(conn, "CLIPBOARD")?;
        let targets = intern_atom(conn, "TARGETS")?;
        let multiple = intern_atom(conn, "MULTIPLE")?;
        let timestamp = intern_atom(conn, "TIMESTAMP")?;
        let incr = intern_atom(conn, "INCR")?;
        let atom_pair = intern_atom(conn, "ATOM_PAIR")?;
        let server_timestamp_prop = intern_atom(conn, "CROSSPASTE_SERVER_TIMESTAMP")?;
        Some(Self {
            clipboard,
            targets,
            multiple,
            timestamp,
            incr,
            atom_pair,
            server_timestamp_prop,
        })
    }
}

pub(super) fn intern_atom(conn: &RustConnection, name: &str) -> Option<Atom> {
    Some(
        conn.intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom,
    )
}

pub(super) fn read_atom_names(
    conn: &RustConnection,
    window: Window,
    property: Atom,
) -> Vec<String> {
    let Some(reply) = conn
        .get_property(true, window, property, AtomEnum::ANY, 0, 4096)
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return Vec::new();
    };
    let Some(atoms) = reply.value32() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for atom in atoms {
        if atom == 0 {
            continue;
        }
        if let Some(name_reply) = conn.get_atom_name(atom).ok().and_then(|c| c.reply().ok())
            && let Ok(name) = String::from_utf8(name_reply.name)
        {
            names.push(name);
        }
    }
    names
}

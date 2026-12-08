use crate::fam;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Desk,
    Daemon,
}

impl Side {
    pub fn name(self) -> &'static str {
        match self {
            Self::Desk => "desk",
            Self::Daemon => "daemon",
        }
    }

    pub fn peer(self) -> Side {
        match self {
            Self::Desk => Self::Daemon,
            Self::Daemon => Self::Desk,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    DaemonToDesk,
    DeskToDaemon,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Request,
    Response,
    Oneway,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MsgType {
    pub fam: &'static str,
    pub t: &'static str,
    pub dir: Dir,
    pub kind: Kind,
    pub reply: Option<&'static str>,
    pub effect: bool,
    pub long: bool,
    pub cap: Option<&'static str>,
}

impl MsgType {
    pub fn sent_by(&self, side: Side) -> bool {
        matches!(
            (self.dir, side),
            (Dir::Both, _) | (Dir::DaemonToDesk, Side::Daemon) | (Dir::DeskToDaemon, Side::Desk)
        )
    }

    pub fn is_generic(&self) -> bool {
        self.fam == GENERIC_FAMILY
    }

    pub(crate) const fn reply(mut self, reply: &'static str) -> Self {
        self.reply = Some(reply);
        self
    }

    pub(crate) const fn effect(mut self) -> Self {
        self.effect = true;
        self
    }

    pub(crate) const fn long(mut self) -> Self {
        self.long = true;
        self
    }

    pub(crate) const fn cap(mut self, cap: &'static str) -> Self {
        self.cap = Some(cap);
        self
    }
}

pub const PROTOCOL_VERSION: u64 = 1;
pub const PROTO_MIN: u32 = 1;
pub const PROTO_MAX: u32 = 1;
pub const FRAME_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const FAMILIES: [&str; 6] = ["link", "session", "tool", "project", "term", "version"];
pub const CAPABILITIES: [&str; 4] = ["git", "pty", "node", "desktop"];
const GENERIC_FAMILY: &str = "*";

pub(crate) const fn ty(fam: &'static str, t: &'static str, dir: Dir, kind: Kind) -> MsgType {
    MsgType {
        fam,
        t,
        dir,
        kind,
        reply: None,
        effect: false,
        long: false,
        cap: None,
    }
}

pub(crate) const UP: Dir = Dir::DaemonToDesk;
pub(crate) const DOWN: Dir = Dir::DeskToDaemon;
pub(crate) const REQ: Kind = Kind::Request;
pub(crate) const RES: Kind = Kind::Response;
pub(crate) const ONE: Kind = Kind::Oneway;

pub static OK: MsgType = ty(GENERIC_FAMILY, "ok", Dir::Both, RES);
pub static ERR: MsgType = ty(GENERIC_FAMILY, "err", Dir::Both, RES);

static TABLES: [&[MsgType]; 6] = [
    &fam::link::TYPES,
    &fam::session::TYPES,
    &fam::tool::TYPES,
    &fam::project::TYPES,
    &fam::term::TYPES,
    &fam::version::TYPES,
];

pub fn family(name: &str) -> Option<&'static str> {
    FAMILIES.iter().copied().find(|fam| *fam == name)
}

pub fn lookup(fam: &str, t: &str) -> Option<&'static MsgType> {
    match t {
        "ok" => family(fam).map(|_| &OK),
        "err" => family(fam).map(|_| &ERR),
        _ => types().find(|ty| ty.fam == fam && ty.t == t),
    }
}

pub fn types() -> impl Iterator<Item = &'static MsgType> {
    TABLES.iter().flat_map(|table| table.iter())
}

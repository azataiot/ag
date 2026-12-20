use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    Invalid,
    Conflict,
    Permission,
    Other,
}

#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    // The server could not be reached at all, so a copy on this machine
    // may stand in for its answer.
    unreachable: bool,
    // The server, or a proxy in front of it, could not answer this once,
    // as with a 502 or a connection that dropped: the same request may well
    // work a moment later.
    transient: bool,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Other,
            message: message.into(),
            unreachable: false,
            transient: false,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::NotFound,
            message: message.into(),
            unreachable: false,
            transient: false,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Invalid,
            message: message.into(),
            unreachable: false,
            transient: false,
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Conflict,
            message: message.into(),
            unreachable: false,
            transient: false,
        }
    }

    pub fn permission(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Permission,
            message: message.into(),
            unreachable: false,
            transient: false,
        }
    }

    // A failure to reach a server: the kind stays Other, so a caller that
    // waits out a server that is down still does.
    pub(crate) fn unreachable(message: impl Into<String>) -> Self {
        Error {
            unreachable: true,
            ..Error::new(message)
        }
    }

    pub fn is_unreachable(&self) -> bool {
        self.unreachable
    }

    // A failure that a wait sits out: the server could not be reached, or
    // could not answer this once. The kind stays Other.
    pub fn transient(message: impl Into<String>) -> Self {
        Error {
            transient: true,
            ..Error::new(message)
        }
    }

    pub fn is_transient(&self) -> bool {
        self.transient || self.unreachable
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn io(path: &std::path::Path, e: std::io::Error) -> Self {
        let kind = match e.kind() {
            std::io::ErrorKind::NotFound => ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorKind::Permission,
            _ => ErrorKind::Other,
        };
        Error {
            kind,
            message: format!("{}: {e}", path.display()),
            unreachable: false,
            transient: false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        let kind = match e.kind() {
            std::io::ErrorKind::NotFound => ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorKind::Permission,
            _ => ErrorKind::Other,
        };
        Error {
            kind,
            message: e.to_string(),
            unreachable: false,
            transient: false,
        }
    }
}

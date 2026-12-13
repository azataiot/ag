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
    // The files a sync stopped on, when it stopped on a conflict.
    paths: Vec<String>,
    // The server could not be reached at all, so a copy on this machine
    // may stand in for its answer.
    unreachable: bool,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Other,
            message: message.into(),
            paths: Vec::new(),
            unreachable: false,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::NotFound,
            message: message.into(),
            paths: Vec::new(),
            unreachable: false,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Invalid,
            message: message.into(),
            paths: Vec::new(),
            unreachable: false,
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Conflict,
            message: message.into(),
            paths: Vec::new(),
            unreachable: false,
        }
    }

    pub fn permission(message: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Permission,
            message: message.into(),
            paths: Vec::new(),
            unreachable: false,
        }
    }

    // Adds a sentence about what else happened in the same run. The kind
    // stays, so a caller that branches on it still sees the first failure.
    pub(crate) fn with_note(mut self, note: impl AsRef<str>) -> Self {
        self.message.push_str(note.as_ref());
        self
    }

    pub(crate) fn with_paths(mut self, paths: Vec<String>) -> Self {
        self.paths = paths;
        self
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

    pub fn paths(&self) -> &[String] {
        &self.paths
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
            paths: Vec::new(),
            unreachable: false,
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
            paths: Vec::new(),
            unreachable: false,
        }
    }
}

use std::fmt;

/// What went wrong, in a form the assistant can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The window, element or file does not exist.
    NotFound,
    /// More than one thing matches.
    Ambiguous,
    /// The element is gone or no longer where it was read. Read again.
    Stale,
    /// Something else is on top of the target.
    Covered,
    /// Windows refuses, for example because the app runs as administrator.
    Denied,
    /// The app or element does not offer this.
    Unsupported,
    Timeout,
    /// The user is using the computer and did not let the assistant use it too.
    InUse,
    /// The user pressed stop, or the client cancelled the call.
    Stopped,
    /// The arguments make no sense.
    Invalid,
    Failed,
}

impl ErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotFound => "NOT_FOUND",
            Self::Ambiguous => "AMBIGUOUS_TARGET",
            Self::Stale => "STALE_REF",
            Self::Covered => "COVERED",
            Self::Denied => "DENIED",
            Self::Unsupported => "UNSUPPORTED",
            Self::Timeout => "TIMEOUT",
            Self::InUse => "IN_USE",
            Self::Stopped => "STOPPED",
            Self::Invalid => "INVALID_ARGS",
            Self::Failed => "FAILED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
    pub fn stopped() -> Self {
        Self::new(ErrorKind::Stopped, "Stopped.")
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.message)
    }
}

impl std::error::Error for Error {}

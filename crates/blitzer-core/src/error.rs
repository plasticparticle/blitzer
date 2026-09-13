use std::path::PathBuf;

/// Errors that map 1:1 onto CLI exit codes and `--json` error codes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("usage: {0}")]
    Usage(String),
    #[error("selection cancelled")]
    Cancelled,
    #[error("required tool `{tool}` not found in PATH{}", hint.as_ref().map(|h| format!(" ({h})")).unwrap_or_default())]
    ToolMissing { tool: String, hint: Option<String> },
    #[error("`{tool}` failed with status {status}: {stderr}")]
    ToolFailed { tool: String, status: i32, stderr: String },
    #[error("daemon unreachable: {0}")]
    Daemon(String),
    #[error("not recording")]
    NotRecording,
    #[error("already recording ({0})")]
    AlreadyRecording(PathBuf),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("config error: {0}")]
    Config(String),
    #[error("i/o error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Process exit code for this error. Documented in ARCHITECTURE.md §3.
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Usage(_) => 2,
            Error::Cancelled => 3,
            Error::ToolMissing { .. } => 4,
            Error::Daemon(_) => 5,
            _ => 1,
        }
    }

    /// Stable machine-readable code for `--json` output.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Usage(_) => "usage",
            Error::Cancelled => "cancelled",
            Error::ToolMissing { .. } => "tool_missing",
            Error::ToolFailed { .. } => "tool_failed",
            Error::Daemon(_) => "daemon",
            Error::NotRecording => "not_recording",
            Error::AlreadyRecording(_) => "already_recording",
            Error::Unsupported(_) => "unsupported",
            Error::Config(_) => "config",
            Error::Io { .. } => "io",
            Error::Other(_) => "other",
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({ "code": self.code(), "message": self.to_string() });
        if let Error::ToolMissing { tool, .. } = self {
            v["tool"] = serde_json::Value::String(tool.clone());
        }
        v
    }

    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io { path: path.into(), source }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Other(anyhow::anyhow!("history db: {e}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Other(anyhow::anyhow!("json: {e}"))
    }
}

//! Error type shared by the port.

use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("DSP error: {0}")]
    Dsp(String),

    #[error("front end error: {0}")]
    Frontend(String),

    #[error("feature not available: {0}")]
    Unavailable(String),

    #[error("{0}")]
    Other(String),
}

impl From<libloading::Error> for Error {
    fn from(e: libloading::Error) -> Self {
        Error::Unavailable(format!("dynamic library: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn config(msg: impl Into<String>) -> Self {
        Self::Config(msg.into())
    }
    pub fn protocol(msg: impl Into<String>) -> Self {
        Self::Protocol(msg.into())
    }
    pub fn dsp(msg: impl Into<String>) -> Self {
        Self::Dsp(msg.into())
    }
    pub fn frontend(msg: impl Into<String>) -> Self {
        Self::Frontend(msg.into())
    }
    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

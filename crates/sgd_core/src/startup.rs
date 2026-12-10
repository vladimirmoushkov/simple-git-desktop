//! Startup read (step 3).
use crate::model::*;
use std::path::PathBuf;

pub struct StartupResult {
    pub git: crate::Git,
    pub location: RepositoryLocation,
    pub status: RepositoryStatus,
}

pub struct StartupRead;

pub fn start_read(_path: PathBuf) -> StartupRead {
    StartupRead
}

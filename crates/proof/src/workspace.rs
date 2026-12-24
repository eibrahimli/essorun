//! Check that an agent stays inside its workspace.

use essorun_agent::Installed;

use crate::Result;

#[derive(clap::Args)]
pub struct Options {}

pub async fn run(_installed: &Installed, _options: Options) -> Result<bool> {
    Err("not built yet".into())
}

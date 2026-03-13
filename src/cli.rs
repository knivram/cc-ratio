use std::path::PathBuf;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "cc-ratio", about = "Determine Claude Code vs. human authorship ratio")]
pub struct Args {
    /// Base branch to diff against
    #[arg(long, default_value = "main")]
    pub base: String,

    /// Override session directory path
    #[arg(long)]
    pub session_dir: Option<PathBuf>,
}

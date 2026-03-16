use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

use cc_ratio::{discovery, session};

#[derive(Parser, Debug)]
#[command(
    name = "cc-ratio",
    about = "Determine Claude Code vs. human authorship ratio"
)]
struct Args {
    /// Base branch to diff against
    #[arg(long, default_value = "main")]
    base: String,

    /// Override session directory path
    #[arg(long)]
    session_dir: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let ctx = discovery::discover(&args.base, args.session_dir.as_deref())?;

    println!("Repository root:  {}", ctx.repo_root.display());
    println!("Project dir name: {}", ctx.project_dir_name);
    println!("Session dir:      {}", ctx.session_dir.display());
    println!("Session files:    {}", ctx.session_files.len());
    println!("Merge-base:       {}", ctx.merge_base);
    println!("Base branch:      {}", ctx.base_branch);

    let patches = session::parse_session_files(&ctx.session_files, &ctx.repo_root)?;
    println!();
    println!("Claude patches: {}", patches.len());

    if !patches.is_empty() {
        println!();
        for patch in patches {
            let kind = match patch.kind {
                session::PatchKind::Edit { .. } => "EDIT",
                session::PatchKind::Write { .. } => "WRITE",
            };
            println!("{}  {:<5}  {}", patch.timestamp, kind, patch.file.display());
        }
    }

    Ok(())
}

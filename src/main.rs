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

    // Phase 2: parse session files for Claude patches
    let patches = session::parse_sessions(&ctx.session_files, &ctx.repo_root)?;

    println!("\nPatches found:    {}", patches.len());
    for patch in &patches {
        match &patch.kind {
            session::PatchKind::Edit {
                old_string,
                new_string,
            } => {
                println!(
                    "  [{}] Edit {} ({} -> {} bytes)",
                    patch.sequence,
                    patch.file.display(),
                    old_string.len(),
                    new_string.len(),
                );
            }
            session::PatchKind::Write { content } => {
                println!(
                    "  [{}] Write {} ({} bytes)",
                    patch.sequence,
                    patch.file.display(),
                    content.len(),
                );
            }
        }
    }

    Ok(())
}

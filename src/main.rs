use anyhow::Result;
use clap::Parser;

use cc_ratio::cli::Args;
use cc_ratio::discovery;

fn main() -> Result<()> {
    let args = Args::parse();

    let ctx = discovery::discover(&args.base, args.session_dir.as_deref())?;

    println!("Repository root:  {}", ctx.repo_root.display());
    println!("Project dir name: {}", ctx.project_dir_name);
    println!("Session dir:      {}", ctx.session_dir.display());
    println!("Session files:    {}", ctx.session_files.len());
    println!("Merge-base:       {}", ctx.merge_base);
    println!("Base branch:      {}", ctx.base_branch);

    Ok(())
}

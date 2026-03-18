use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use git2::Repository;

use cc_ratio::{attribution, diff, discovery, report, session};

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

    /// Output as JSON
    #[arg(long)]
    json: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let ctx = discovery::discover(&args.base, args.session_dir.as_deref())?;
    let repo = Repository::discover(&ctx.repo_root)?;

    let branch = repo
        .head()
        .ok()
        .and_then(|h| h.shorthand().map(str::to_owned))
        .unwrap_or_else(|| "HEAD".to_owned());

    if branch == args.base {
        println!("You are on {branch} — nothing to diff. Switch to a feature branch first.");
        return Ok(());
    }

    let patches = session::parse_session_files(&ctx.session_files, &ctx.repo_root)?;
    let hunks = diff::extract_authored_hunks(&patches);
    let attributions = attribution::attribute_head(&repo, &hunks)?;
    let classification = attribution::classify_branch_diff(&repo, ctx.merge_base, &attributions)?;

    if args.json {
        println!("{}", report::render_json(&classification));
    } else {
        println!("{}", report::render_text(&classification, &branch, &ctx.base_branch));
    }

    Ok(())
}

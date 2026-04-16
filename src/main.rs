use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use git2::{Repository, StatusOptions};

use cc_ratio::{attribution, diff, discovery, ignore_paths::IgnoreMatcher, report, session};

#[derive(Parser, Debug)]
#[command(
    name = "cc-ratio",
    about = "Determine Claude Code vs. human authorship ratio"
)]
struct Args {
    /// Base branch to diff against (defaults to main unless --since is used)
    #[arg(long, conflicts_with = "since")]
    base: Option<String>,

    /// Analyze changes from <rev>..HEAD using any git revision expression
    #[arg(long, conflicts_with = "base")]
    since: Option<String>,

    /// Override session directory path
    #[arg(long)]
    session_dir: Option<PathBuf>,

    /// Output as JSON
    #[arg(long)]
    json: bool,

    /// Exclude files matching <pattern> from analysis (gitignore syntax, repeatable).
    /// Combines with patterns from .cc-ratioignore in the repo root.
    #[arg(long = "ignore", value_name = "PATTERN")]
    ignore: Vec<String>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let explicit_since = args.since.as_deref();
    let baseline_spec = if let Some(revision) = explicit_since {
        discovery::BaselineSpec::SinceRev(revision)
    } else {
        discovery::BaselineSpec::MergeBase(args.base.as_deref().unwrap_or("main"))
    };

    let ctx = discovery::discover(baseline_spec, args.session_dir.as_deref())?;
    let repo = Repository::discover(&ctx.repo_root)?;
    let ignore = IgnoreMatcher::build(&ctx.repo_root, &args.ignore)?;

    let branch = repo
        .head()
        .ok()
        .and_then(|h| h.shorthand().map(str::to_owned))
        .unwrap_or_else(|| "HEAD".to_owned());
    let head_oid = repo.head()?.peel_to_commit().map(|commit| commit.id())?;

    if head_oid == ctx.baseline {
        println!(
            "{}",
            no_changes_message(explicit_since, &ctx.baseline_label)
        );
        return Ok(());
    }

    let patches = session::parse_session_files(&ctx.session_files, &ctx.repo_root)?;
    let hunks = diff::extract_authored_hunks(&patches);
    let attributions = attribution::attribute_head(&repo, &hunks, &ignore)?;
    let classification =
        attribution::classify_branch_diff(&repo, ctx.baseline, &attributions, &ignore)?;

    if args.json {
        println!("{}", report::render_json(&classification));
    } else {
        println!(
            "{}",
            report::render_text(&classification, &branch, &ctx.baseline_label)
        );
    }

    if !args.json && has_uncommitted_changes(&repo) {
        let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
        let hint = "hint: uncommitted changes are not included — commit them and re-run to get the full picture";
        if tty {
            use owo_colors::OwoColorize;
            eprintln!("\n{}", hint.dimmed());
        } else {
            eprintln!("\n{}", hint);
        }
    }

    Ok(())
}

fn has_uncommitted_changes(repo: &Repository) -> bool {
    let mut opts = StatusOptions::new();
    opts.include_untracked(true);
    repo.statuses(Some(&mut opts))
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

fn no_changes_message(since: Option<&str>, baseline_label: &str) -> String {
    match since {
        Some(_) => format!("No changes to analyze between HEAD and {baseline_label}."),
        None => format!(
            "No changes to analyze relative to {baseline_label}. Switch to a feature branch or use --since <rev>."
        ),
    }
}

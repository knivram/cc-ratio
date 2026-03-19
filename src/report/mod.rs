use std::io::IsTerminal;

use owo_colors::OwoColorize;

use crate::attribution::ClassificationReport;

pub fn render_text(report: &ClassificationReport, branch: &str, base: &str) -> String {
    let tty = std::io::stdout().is_terminal();
    let total = report.total_changed_lines;
    let human = report.total_human_lines;
    let claude = report.total_claude_lines;
    let files = report.files.len();

    let human_pct = pct(human, total);
    let claude_pct = pct(claude, total);

    let bar_width = 30;

    let mut out = Vec::new();

    // Header
    let header = format!("cc-ratio · {} ↔ {}", branch, base);
    let stats = format!("{} files · {} lines in diff", files, total);
    if tty {
        out.push(format!("{}", header.bold()));
        out.push(format!("{}", stats.dimmed()));
    } else {
        out.push(header);
        out.push(stats);
    }
    out.push(String::new());

    // Human bar row
    let human_bar = progress_bar(human_pct / 100.0, bar_width);
    let human_line = format!(
        "  Human   {}  {:>3}%  {:>4} lines",
        human_bar, human_pct as u64, human
    );
    if tty {
        out.push(format!(
            "  {}   {}  {}  {}",
            "Human".cyan(),
            human_bar.cyan(),
            format!("{:>3}%", human_pct as u64).cyan(),
            format!("{:>4} lines", human).dimmed()
        ));
    } else {
        out.push(human_line);
    }

    // Claude bar row
    let claude_bar = progress_bar(claude_pct / 100.0, bar_width);
    let claude_line = format!(
        "  Claude  {}  {:>3}%  {:>4} lines",
        claude_bar, claude_pct as u64, claude
    );
    if tty {
        out.push(format!(
            "  {}  {}  {}  {}",
            "Claude".yellow(),
            claude_bar.yellow(),
            format!("{:>3}%", claude_pct as u64).yellow(),
            format!("{:>4} lines", claude).dimmed()
        ));
    } else {
        out.push(claude_line);
    }
    out.push(String::new());

    // Verdict
    let v = verdict(claude_pct);
    if tty {
        let colored_v = match verdict_color(claude_pct) {
            VerdictColor::Cyan => format!("{}", v.cyan()),
            VerdictColor::Green => format!("{}", v.green()),
            VerdictColor::Yellow => format!("{}", v.yellow()),
        };
        out.push(format!("{} {}", "→".dimmed(), colored_v));
    } else {
        out.push(format!("→ {}", v));
    }

    out.join("\n")
}

pub fn render_json(report: &ClassificationReport) -> String {
    serde_json::to_string_pretty(report).expect("serialization cannot fail")
}

fn pct(n: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        (n as f64 / total as f64) * 100.0
    }
}

fn progress_bar(filled: f64, width: usize) -> String {
    let filled_count = (filled * width as f64).round() as usize;
    let empty_count = width.saturating_sub(filled_count);
    format!("{}{}", "█".repeat(filled_count), "░".repeat(empty_count))
}

fn verdict(claude_pct: f64) -> &'static str {
    if claude_pct > 80.0 {
        "AI-generated changeset"
    } else if claude_pct > 60.0 {
        "claude-led changeset with human refinement"
    } else if claude_pct >= 40.0 {
        "collaborative changeset"
    } else if claude_pct >= 20.0 {
        "human-led changeset with targeted Claude assistance"
    } else {
        "human-authored changeset"
    }
}

enum VerdictColor {
    Cyan,
    Green,
    Yellow,
}

fn verdict_color(claude_pct: f64) -> VerdictColor {
    if claude_pct > 80.0 {
        VerdictColor::Green
    } else if claude_pct >= 40.0 {
        VerdictColor::Yellow
    } else {
        VerdictColor::Cyan
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::attribution::{ClassificationReport, ClassifiedFile};

    fn make_report(human: usize, claude: usize) -> ClassificationReport {
        ClassificationReport {
            files: vec![ClassifiedFile {
                file: PathBuf::from("src/lib.rs"),
                claude_lines: claude,
                human_lines: human,
                total_changed_lines: human + claude,
            }],
            total_claude_lines: claude,
            total_human_lines: human,
            total_changed_lines: human + claude,
        }
    }

    #[test]
    fn renders_file_and_total_summary() {
        let report = make_report(2, 3);
        let rendered = render_text(&report, "feat/test", "main");

        assert!(rendered.contains("feat/test"));
        assert!(rendered.contains("main"));
        assert!(rendered.contains("5 lines"));
        assert!(rendered.contains("Human"));
        assert!(rendered.contains("Claude"));
    }

    #[test]
    fn render_text_zero_total_no_panic() {
        let report = ClassificationReport {
            files: vec![],
            total_claude_lines: 0,
            total_human_lines: 0,
            total_changed_lines: 0,
        };
        let rendered = render_text(&report, "main", "main");
        assert!(rendered.contains("0 lines"));
    }

    #[test]
    fn render_text_all_claude() {
        let report = make_report(0, 100);
        let rendered = render_text(&report, "feat/ai", "main");
        assert!(rendered.contains("AI-generated changeset"));
    }

    #[test]
    fn render_json_roundtrip() {
        let report = make_report(10, 5);
        let json = render_json(&report);
        let deserialized: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized["total_human_lines"], 10);
        assert_eq!(deserialized["total_claude_lines"], 5);
        assert_eq!(deserialized["total_changed_lines"], 15);
    }
}

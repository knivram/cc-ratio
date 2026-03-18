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

    let divider = "──────────────────────────────────────────────────";

    let mut out = Vec::new();

    // Header
    out.push(format!("scanning {} against {}...", branch, base));
    out.push(format!(
        "{} files changed · {} lines in diff",
        files, total
    ));
    out.push(String::new());

    // Section title
    let title = "AUTHORSHIP BREAKDOWN";
    if tty {
        out.push(format!("{}", title.bold().white()));
        out.push(format!("{}", divider.dimmed()));
    } else {
        out.push(title.to_owned());
        out.push(divider.to_owned());
    }
    out.push(String::new());

    // Human row
    let human_label = format!("Human authored     {:>4} lines   {:>3}%", human, human_pct as u64);
    if tty {
        out.push(format!("{}", human_label.cyan()));
    } else {
        out.push(human_label);
    }
    let human_bar = progress_bar(human_pct / 100.0, 50);
    out.push(human_bar);
    out.push(String::new());

    // Claude row
    let claude_label = format!(
        "Claude generated   {:>4} lines   {:>3}%",
        claude, claude_pct as u64
    );
    if tty {
        out.push(format!("{}", claude_label.yellow()));
    } else {
        out.push(claude_label);
    }
    let claude_bar = progress_bar(claude_pct / 100.0, 50);
    out.push(claude_bar);
    out.push(String::new());

    // Footer divider + totals
    if tty {
        out.push(format!("{}", divider.dimmed()));
    } else {
        out.push(divider.to_owned());
    }
    out.push(format!("total              {:>4} lines   {} files", total, files));
    out.push(String::new());

    // Verdict
    let v = verdict(claude_pct);
    let verdict_line = format!("verdict: {}", v);
    if tty {
        let colored = match verdict_color(claude_pct) {
            VerdictColor::Cyan => format!("verdict: {}", v.cyan()),
            VerdictColor::Green => format!("verdict: {}", v.green()),
            VerdictColor::Yellow => format!("verdict: {}", v.yellow()),
        };
        out.push(colored);
    } else {
        out.push(verdict_line);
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
    format!(
        "{}{}",
        "█".repeat(filled_count),
        "░".repeat(empty_count)
    )
}

fn verdict(claude_pct: f64) -> &'static str {
    if claude_pct > 80.0 {
        "AI-generated branch"
    } else if claude_pct > 60.0 {
        "claude-led branch with human refinement"
    } else if claude_pct >= 40.0 {
        "collaborative branch"
    } else if claude_pct >= 20.0 {
        "human-led branch with targeted Claude assistance"
    } else {
        "human-authored branch"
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
        assert!(rendered.contains("Human authored"));
        assert!(rendered.contains("Claude generated"));
        assert!(rendered.contains("verdict:"));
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
        assert!(rendered.contains("AI-generated"));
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

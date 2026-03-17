use crate::attribution::ClassificationReport;

pub fn render_text(report: &ClassificationReport) -> String {
    let mut lines = Vec::new();

    for file in &report.files {
        lines.push(format!(
            "{:<30} {:>4} lines  {:>4} claude  {:>4} human",
            file.file.display(),
            file.total_changed_lines,
            file.claude_lines,
            file.human_lines
        ));
    }

    if !report.files.is_empty() {
        lines.push(String::new());
    }

    lines.push(format!(
        "Total: {} lines changed  {} claude  {} human",
        report.total_changed_lines, report.total_claude_lines, report.total_human_lines
    ));

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::attribution::ClassifiedFile;

    #[test]
    fn renders_file_and_total_summary() {
        let report = ClassificationReport {
            files: vec![ClassifiedFile {
                file: PathBuf::from("src/lib.rs"),
                claude_lines: 3,
                human_lines: 2,
                total_changed_lines: 5,
            }],
            total_claude_lines: 3,
            total_human_lines: 2,
            total_changed_lines: 5,
        };

        let rendered = render_text(&report);

        assert!(rendered.contains("src/lib.rs"));
        assert!(rendered.contains("5 lines"));
        assert!(rendered.contains("3 claude"));
        assert!(rendered.contains("2 human"));
        assert!(rendered.contains("Total: 5 lines changed"));
    }
}

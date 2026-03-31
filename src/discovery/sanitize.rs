use std::path::Path;

/// Convert an absolute path to Claude Code's project directory name format.
///
/// Strips trailing `/` then replaces `/` and `.` with `-`.
/// e.g. `/Users/marvin/project` → `-Users-marvin-project`
pub fn sanitize_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    trimmed.replace(['/', '.'], "-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn basic_path() {
        assert_eq!(
            sanitize_path(Path::new("/Users/marvin/project")),
            "-Users-marvin-project"
        );
    }

    #[test]
    fn nested_path() {
        assert_eq!(
            sanitize_path(Path::new(
                "/Users/marvin/Documents/Private/Projects/cc-ratio"
            )),
            "-Users-marvin-Documents-Private-Projects-cc-ratio"
        );
    }

    #[test]
    fn trailing_slash() {
        assert_eq!(
            sanitize_path(Path::new("/Users/marvin/project/")),
            "-Users-marvin-project"
        );
    }

    #[test]
    fn root_path() {
        assert_eq!(sanitize_path(Path::new("/")), "");
    }

    #[test]
    fn path_with_hyphens() {
        assert_eq!(
            sanitize_path(Path::new("/my-project/sub-dir")),
            "-my-project-sub-dir"
        );
    }

    #[test]
    fn single_component() {
        assert_eq!(sanitize_path(Path::new("/project")), "-project");
    }

    #[test]
    fn path_with_dots() {
        assert_eq!(
            sanitize_path(Path::new("/Users/marvin/my.project")),
            "-Users-marvin-my-project"
        );
    }
}

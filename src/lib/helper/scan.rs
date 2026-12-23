//! Shared scanner for LaTeX projects.
//!
//! The scan skips what git would ignore (`.gitignore`, `.git/info/exclude`,
//! the global ignore file, `.ignore` files, parent-directory gitignores) and
//! hidden files such as `.git`, ripgrep-style. `.latexmkrc` is whitelisted
//! because latexmk reads it from the cache's working directory. With
//! `no_ignore`, the walker becomes a plain recursive walk that visits
//! everything, like a bare `WalkDir`.

use ignore::WalkBuilder;
use log::{debug, warn};
use std::path::Path;

/// The whitelist rule that keeps `.latexmkrc` (a hidden dotfile) in the scan.
/// latexmk reads this file from the working directory of the cached project,
/// so it must not be skipped by the hidden-file rule.
const LATEXMKRC_WHITELIST: &str = "!.latexmkrc\n";

/// Builds the walker that scans the LaTeX project at `root`.
///
/// By default, ripgrep-style ignore rules apply: `.gitignore`,
/// `.git/info/exclude`, the global gitignore, `.ignore` files, parent
/// gitignores, and hidden files (including `.git`) are skipped. The
/// git-related rules apply even outside a git repository (`require_git(false)`),
/// as arXiv project folders are often non-repo exports. `.latexmkrc` is
/// whitelisted, see [`whitelist_latexmkrc`].
///
/// With `no_ignore`, all standard filters are disabled and the walker visits
/// every file and directory, equivalent to a plain recursive walk that does
/// not follow symlinks.
pub fn project_walker(root: &Path, no_ignore: bool) -> ignore::Walk {
    let mut builder = WalkBuilder::new(root);

    // Apply the git-related rules even outside a git repository: arXiv
    // submissions are usually not git checkouts.
    builder.require_git(false);

    if no_ignore {
        // Disable all standard filters (hidden, parents, .ignore, git_ignore,
        // git_global, git_exclude): a plain walk that visits everything.
        builder.standard_filters(false);
        return builder.build();
    }

    whitelist_latexmkrc(&mut builder);

    builder.build()
}

/// Whitelists `.latexmkrc` with a gitignore negation in a temporary ignore file.
///
/// The `ignore` crate's override globs cannot whitelist a single hidden file:
/// as soon as one whitelist glob exists, every other file is reported as
/// ignored ("include-only" mode). A gitignore negation in an ignore file
/// instead bypasses the hidden-file rule without such side effects, and an
/// explicit ignore in the project's own `.gitignore` still takes precedence
/// over this whitelist (git semantics).
///
/// [`WalkBuilder::add_ignore`] parses the file eagerly, so the temporary file
/// is deleted right after the call. If it cannot be written, the scan continues
/// without the whitelist (`.latexmkrc` is then treated like any other hidden
/// file) rather than failing the whole run.
fn whitelist_latexmkrc(builder: &mut WalkBuilder) {
    let path = std::env::temp_dir().join(format!(
        "alc-ng-latexmkrc-{}-{}",
        std::process::id(),
        fastrand::u64(..)
    ));

    if let Err(err) = std::fs::write(&path, LATEXMKRC_WHITELIST) {
        warn!(
            "Could not write the .latexmkrc whitelist to {}: {}. Continuing without it.",
            path.display(),
            err
        );
        return;
    }

    let err = builder.add_ignore(&path);

    // The ignore file was parsed eagerly; the temporary file is not needed.
    if let Err(err) = std::fs::remove_file(&path) {
        debug!("Could not remove {}: {}", path.display(), err);
    }

    if let Some(err) = err {
        warn!(
            "Could not parse the .latexmkrc whitelist {}: {}. Continuing without it.",
            path.display(),
            err
        );
    }
}

#[cfg(test)]
mod tests {
    use super::project_walker;
    use std::{fs, path::Path};
    use temp_dir::TempDir;

    /// Writes the files (relative path and content) into a new temporary project.
    fn write_project(files: &[(&str, &[u8])]) -> TempDir {
        let dir = TempDir::with_prefix("alc-ng-scan-").unwrap();
        for (path, content) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        dir
    }

    /// Returns the sorted relative paths the walker yields.
    fn walked(root: &Path, no_ignore: bool) -> Vec<String> {
        let mut paths: Vec<String> = project_walker(root, no_ignore)
            .filter_map(|entry| entry.ok())
            .map(|entry| {
                entry
                    .path()
                    .strip_prefix(root)
                    .unwrap_or(entry.path())
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        paths.sort();
        paths
    }

    /// `.latexmkrc` survives the hidden-file rule at the root and nested, while
    /// `.git`, other hidden files and gitignored files are still skipped.
    #[test]
    fn latexmkrc_is_whitelisted_while_other_ignored_entries_are_skipped() {
        let dir = write_project(&[
            ("main.tex", b"main"),
            (".latexmkrc", b"$pdflatex = 'xelatex';"),
            ("sub/.latexmkrc", b"nested"),
            (".git/HEAD", b"ref: refs/heads/main"),
            (".git/objects/ab/cdef", b"object"),
            (".DS_Store", b"clutter"),
            (".vscode/settings.json", b"{}"),
            ("secret.tex", b"secret"),
            (".gitignore", b"secret.tex\n"),
            ("sub/keep.tex", b"keep"),
        ]);
        let root = dir.path();

        let paths = walked(root, false);
        let yielded = |name: &str| paths.iter().any(|p| p == name);

        // The whitelist keeps .latexmkrc despite the hidden-file rule.
        assert!(yielded(".latexmkrc"));
        assert!(yielded("sub/.latexmkrc"));

        // Everything else that is hidden or gitignored is skipped.
        for skipped in [
            ".git",
            ".git/HEAD",
            ".git/objects",
            ".DS_Store",
            ".vscode",
            "secret.tex",
        ] {
            assert!(!yielded(skipped), "{skipped} should be skipped");
        }

        // Ordinary and gitignore-whitelisted entries are kept.
        assert!(yielded("main.tex"));
        assert!(yielded("sub/keep.tex"));
    }

    /// Gitignore negations (`!keep.tex`) still work alongside the whitelist.
    #[test]
    fn gitignore_negations_still_work() {
        let dir = write_project(&[
            (".gitignore", b"*.tex\n!keep.tex\n"),
            ("keep.tex", b"keep"),
            ("drop.tex", b"drop"),
        ]);

        let paths = walked(dir.path(), false);
        assert!(paths.iter().any(|p| p == "keep.tex"));
        assert!(!paths.iter().any(|p| p == "drop.tex"));
    }

    /// An explicit ignore in the project's own `.gitignore` takes precedence
    /// over the whitelist (git semantics): `.latexmkrc` stays skipped.
    #[test]
    fn explicit_gitignore_of_latexmkrc_wins() {
        let dir = write_project(&[
            (".gitignore", b".latexmkrc\n"),
            (".latexmkrc", b"$pdflatex = 'xelatex';"),
        ]);

        let paths = walked(dir.path(), false);
        assert!(!paths.iter().any(|p| p == ".latexmkrc"));
    }

    /// `no_ignore` disables all filters: a plain walk that visits everything.
    #[test]
    fn no_ignore_walks_everything() {
        let dir = write_project(&[
            ("main.tex", b"main"),
            (".latexmkrc", b"$pdflatex = 'xelatex';"),
            (".git/HEAD", b"ref: refs/heads/main"),
            (".DS_Store", b"clutter"),
            ("secret.tex", b"secret"),
            (".gitignore", b"secret.tex\n"),
        ]);
        let root = dir.path();

        let paths = walked(root, true);
        let yielded = |name: &str| paths.iter().any(|p| p == name);

        assert!(yielded("main.tex"));
        assert!(yielded(".latexmkrc"));
        assert!(yielded(".git"));
        assert!(yielded(".git/HEAD"));
        assert!(yielded(".DS_Store"));
        assert!(yielded("secret.tex"));
    }
}

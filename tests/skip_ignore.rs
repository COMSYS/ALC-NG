mod common;

#[cfg(test)]
mod tests {
    use crate::common::{run_cleaner, write_project};

    use alc_ng::cleaner::config::CleanerConfig;

    const MAIN: &[u8] = br"\documentclass{article}
\begin{document}
Hello World!
\end{document}
";

    fn config() -> CleanerConfig {
        CleanerConfig {
            force: true,
            skip_watermark: true,
            ..Default::default()
        }
    }

    fn config_no_ignore() -> CleanerConfig {
        CleanerConfig {
            no_ignore: true,
            ..config()
        }
    }

    /// Returns `true` if `needle` is among the files reported as deleted
    /// (scanned but unused), which only lists entries the scan actually saw.
    fn was_reported_unused(
        submission: &alc_ng::cleaner::submission::Submission,
        needle: &str,
    ) -> bool {
        submission
            .deletion_stats
            .files_deleted
            .iter()
            .any(|f| f == needle || f.starts_with(&format!("{needle}/")))
    }

    /// A file that git would ignore never enters the cache, the compilation or
    /// the output, even when it would otherwise be kept (`anc/` files are).
    #[test]
    fn gitignored_files_are_not_in_output() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".gitignore", b"anc/\n"),
            ("anc/data.txt", b"data"),
        ]);

        let (submission, target, result) =
            run_cleaner("skip_ignore_gitignored_cleaned", project.path(), config());
        result.unwrap();

        assert!(target.join("main.tex").is_file());
        assert!(!target.join("anc").exists());
        // The skipped file is not even reported as deleted: it was never scanned.
        assert!(!was_reported_unused(&submission, "anc/data.txt"));
    }

    /// `no_ignore` scans everything: the gitignored file is kept like any other
    /// ancillary file.
    #[test]
    fn no_ignore_includes_gitignored_files() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".gitignore", b"anc/\n"),
            ("anc/data.txt", b"data"),
        ]);

        let (_, target, result) = run_cleaner(
            "skip_ignore_no_ignore_cleaned",
            project.path(),
            config_no_ignore(),
        );
        result.unwrap();

        assert_eq!(std::fs::read(target.join("anc/data.txt")).unwrap(), b"data");
    }

    /// `.git` and its contents are hidden and never scanned, so they neither
    /// enter the output nor the deletion statistics.
    #[test]
    fn git_directory_is_not_scanned() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".git/HEAD", b"ref: refs/heads/main"),
            (".git/config", b"[core]"),
            (".git/objects/ab/cdef", b"object"),
        ]);

        let (submission, target, result) =
            run_cleaner("skip_ignore_git_dir_cleaned", project.path(), config());
        result.unwrap();

        assert!(target.join("main.tex").is_file());
        assert!(!target.join(".git").exists());
        assert!(!was_reported_unused(&submission, ".git"));
    }

    /// Hidden files and directories (`.DS_Store`, `.vscode`, dotfiles) are
    /// skipped like `.git`.
    #[test]
    fn hidden_files_are_skipped() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".DS_Store", b"clutter"),
            (".vscode/settings.json", b"{}"),
            (".hidden.tex", b"hidden"),
        ]);

        let (submission, target, result) =
            run_cleaner("skip_ignore_hidden_cleaned", project.path(), config());
        result.unwrap();

        assert!(target.join("main.tex").is_file());
        assert!(!target.join(".DS_Store").exists());
        assert!(!target.join(".vscode").exists());
        assert!(!target.join(".hidden.tex").exists());
        assert!(!was_reported_unused(&submission, ".DS_Store"));
        assert!(!was_reported_unused(&submission, ".vscode"));
        assert!(!was_reported_unused(&submission, ".hidden.tex"));
    }

    /// Gitignore negations re-include files: `!anc/keep.txt` keeps the file
    /// even though `anc/*.txt` ignores it.
    #[test]
    fn gitignore_negations_are_respected() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".gitignore", b"anc/*.txt\n!anc/keep.txt\n"),
            ("anc/keep.txt", b"keep"),
            ("anc/drop.txt", b"drop"),
        ]);

        let (_, target, result) =
            run_cleaner("skip_ignore_negation_cleaned", project.path(), config());
        result.unwrap();

        assert_eq!(std::fs::read(target.join("anc/keep.txt")).unwrap(), b"keep");
        assert!(!target.join("anc/drop.txt").exists());
    }

    /// A `.gitignore` in a subdirectory applies to that subtree.
    #[test]
    fn nested_gitignore_applies() {
        let project = write_project(&[
            ("main.tex", MAIN),
            ("anc/data/.gitignore", b"secret.txt\n"),
            ("anc/data/secret.txt", b"secret"),
            ("anc/data/public.txt", b"public"),
        ]);

        let (_, target, result) =
            run_cleaner("skip_ignore_nested_cleaned", project.path(), config());
        result.unwrap();

        assert_eq!(
            std::fs::read(target.join("anc/data/public.txt")).unwrap(),
            b"public"
        );
        assert!(!target.join("anc/data/secret.txt").exists());
    }

    /// `.git/info/exclude` applies even without a real git repository
    /// (`require_git(false)`).
    #[test]
    fn git_info_exclude_is_respected() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".git/info/exclude", b"anc/excluded.txt\n"),
            ("anc/excluded.txt", b"excluded"),
            ("anc/kept.txt", b"kept"),
        ]);

        let (_, target, result) =
            run_cleaner("skip_ignore_exclude_cleaned", project.path(), config());
        result.unwrap();

        assert_eq!(std::fs::read(target.join("anc/kept.txt")).unwrap(), b"kept");
        assert!(!target.join("anc/excluded.txt").exists());
    }

    /// A file that the 00README declares but the scan skipped would silently
    /// break the compilation: the run bails with a `--no-ignore` hint.
    #[test]
    fn readme_declared_file_skipped_bails() {
        let project = write_project(&[
            ("main.tex", MAIN),
            ("00README.XXX", b"main.tex toplevelfile\n"),
            (".gitignore", b"main.tex\n"),
        ]);

        let (_, _, result) = run_cleaner("skip_ignore_bail_cleaned", project.path(), config());

        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("main.tex"),
            "error does not name the file: {err}"
        );
        assert!(err.contains("--no-ignore"), "error lacks the hint: {err}");
    }

    /// With `no_ignore` the declared file is scanned and the run succeeds.
    #[test]
    fn readme_declared_file_with_no_ignore_compiles() {
        let project = write_project(&[
            ("main.tex", MAIN),
            ("00README.XXX", b"main.tex toplevelfile\n"),
            (".gitignore", b"main.tex\n"),
        ]);

        let (_, target, result) = run_cleaner(
            "skip_ignore_bail_no_ignore_cleaned",
            project.path(),
            config_no_ignore(),
        );
        result.unwrap();

        assert!(target.join("main.tex").is_file());
    }

    /// `.latexmkrc` is whitelisted: latexmk reads it from the cache's working
    /// directory, so it is scanned even though it is hidden. It is then an
    /// unused file like any other.
    #[test]
    fn latexmkrc_is_scanned_despite_being_hidden() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".latexmkrc", b"$pdflatex = 'pdflatex %O %S';\n"),
        ]);

        let (submission, target, result) =
            run_cleaner("skip_ignore_latexmkrc_cleaned", project.path(), config());
        result.unwrap();

        assert!(target.join("main.tex").is_file());
        // Scanned (whitelisted) and then reported as unused, like any other
        // file that the build does not use. A hidden file that was skipped
        // would not show up here at all.
        assert!(was_reported_unused(&submission, ".latexmkrc"));
    }

    /// Scans a project that ignores `build/` and whose 00README declares `declared`.
    fn scan_with_declared(declared: &str) -> anyhow::Result<()> {
        let readme =
            format!(r#"{{"sources": [{{"filename": "{declared}", "usage": "include"}}]}}"#);
        let project = write_project(&[
            ("00README.json", readme.as_bytes()),
            ("main.tex", b"main"),
            ("figs/a.txt", b"a"),
            ("build/b.txt", b"b"),
            (".gitignore", b"build/\n"),
        ]);
        let target = temp_dir::TempDir::with_prefix("alc-ng-test-").unwrap();

        alc_ng::cleaner::submission::Submission::new(
            std::sync::Arc::new(config()),
            project.path(),
            target.path(),
            "latexmk",
            &vec![],
        )
        .unwrap()
        .scan()
    }

    /// Only declared files that exist but were skipped stop the run, however
    /// their path is spelled.
    #[test]
    fn declared_paths_are_resolved() {
        for scanned in [
            "main.tex",
            "./main.tex",
            "figs/../main.tex",
            "figs/a.txt",
            "missing.txt",
        ] {
            scan_with_declared(scanned).unwrap();
        }
        // Files in a skipped directory are skipped as well
        for skipped in ["build/b.txt", "./build/b.txt"] {
            let err = scan_with_declared(skipped).unwrap_err().to_string();
            assert!(err.contains("--no-ignore"), "error lacks the hint: {err}");
        }
    }
}

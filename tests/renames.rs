mod common;

#[cfg(test)]
mod tests {
    use crate::common::{is_pixel_identical, png, run_cleaner, write_project};

    use alc_ng::cleaner::{config::CleanerConfig, submission::Submission};
    use alc_ng::helper::ContainsByteSlice;
    use std::{path::Path, sync::Arc};
    use temp_dir::TempDir;

    const BIB: &[u8] = br"@book{knuth,
  author = {Donald E. Knuth},
  title = {The TeXbook},
  publisher = {Addison-Wesley},
  year = {1984},
}
";

    fn config() -> CleanerConfig {
        CleanerConfig {
            force: true,
            skip_watermark: true,
            rename_files: true,
            ..Default::default()
        }
    }

    fn read(path: impl AsRef<Path>) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    #[test]
    fn bibliography_and_watermark_follow_renamed_main() {
        let project = write_project(&[
            (
                "main paper.tex",
                br"\documentclass{article}
\begin{document}
See \cite{knuth}.
\bibliographystyle{plain}
\bibliography{refs}
\end{document}
",
            ),
            ("refs.bib", BIB),
        ]);

        let (submission, target, result) = run_cleaner(
            "renames_bibliography_cleaned",
            project.path(),
            CleanerConfig {
                skip_watermark: false,
                ..config()
            },
        );
        result.unwrap();

        assert!(!target.join("main paper.tex").exists());
        assert!(!target.join("main paper.bbl").exists());

        let main = read(target.join("main_paper.tex"));
        assert!(main.contains_slice(b"% Processed with alc-ng"));

        // The generated bibliography is shipped under the name of the renamed main file
        assert!(read(target.join("main_paper.bbl")).contains_slice(b"Knuth"));

        assert!(is_pixel_identical(&submission));
    }

    #[test]
    #[ignore = "main files in subdirectories produce an empty output, also without renaming"]
    fn main_file_in_renamed_folder() {
        let project = write_project(&[
            (
                "my dir/main paper.tex",
                br"\documentclass{article}
\begin{document}
See \cite{knuth}.
\bibliographystyle{plain}
\bibliography{refs}
\end{document}
",
            ),
            ("my dir/refs.bib", BIB),
        ]);

        // Main files are only detected in the project root
        let (submission, target, result) = run_cleaner(
            "renames_subdir_cleaned",
            project.path(),
            CleanerConfig {
                user_provided_main_files: Some(vec!["my dir/main paper.tex".into()]),
                ..config()
            },
        );
        result.unwrap();

        assert!(!target.join("my dir").exists());
        assert!(target.join("my_dir/main_paper.tex").is_file());
        assert!(read(target.join("my_dir/main_paper.bbl")).contains_slice(b"Knuth"));

        assert!(is_pixel_identical(&submission));
    }

    /// File usages of a 00README refer to the original names.
    #[test]
    fn zzrm_with_spaced_names() {
        let document = br"\documentclass{article}
\begin{document}
Hello World!
\end{document}
";
        let project = write_project(&[
            (
                "00README.json",
                br#"{"sources": [
  {"filename": "main paper.tex", "usage": "toplevel"},
  {"filename": "extra file.txt", "usage": "include"},
  {"filename": "notes file.txt", "usage": "ignore"}
]}"#,
            ),
            ("main paper.tex", document),
            ("other main.tex", document),
            ("extra file.txt", b"extra"),
            ("notes file.txt", b"notes"),
        ]);

        let (submission, target, result) =
            run_cleaner("renames_zzrm_cleaned", project.path(), config());
        result.unwrap();

        assert!(target.join("main_paper.tex").is_file());
        assert!(target.join("extra_file.txt").is_file());
        assert!(!target.join("notes_file.txt").exists());
        assert!(!target.join("notes file.txt").exists());
        // Only the top-level file of the 00README is compiled
        assert!(!target.join("other_main.tex").exists());

        assert!(is_pixel_identical(&submission));
    }

    /// A file is not renamed if its new name is already taken.
    #[test]
    fn collision_keeps_both_files() {
        let project = write_project(&[
            (
                "main.tex",
                br"\documentclass{article}
\begin{document}
\input{a b}
\input{a_b}
\end{document}
",
            ),
            ("a b.tex", b"Spaced.\n"),
            ("a_b.tex", b"Underscored.\n"),
        ]);

        let (submission, target, result) =
            run_cleaner("renames_collision_cleaned", project.path(), config());
        result.unwrap();

        assert_eq!(read(target.join("a b.tex")), b"Spaced.\n");
        assert_eq!(read(target.join("a_b.tex")), b"Underscored.\n");
        assert!(read(target.join("main.tex")).contains_slice(br"\input{a b}"));

        assert!(is_pixel_identical(&submission));
    }

    /// `my dir/x.png` keeps its name, as `my_dir/x.png` exists, but `my dir/y.png` is
    /// renamed. The search path `my dir/` must still find the original `x.png`.
    #[test]
    fn partial_folder_collision_keeps_references_correct() {
        let red = png([200, 30, 30]);
        let blue = png([30, 30, 200]);
        let project = write_project(&[
            (
                "main.tex",
                br"\documentclass{article}
\usepackage{graphicx}
\graphicspath{{my dir/}}
\begin{document}
\includegraphics[width=1cm]{x}
\includegraphics[width=1cm]{y}
\includegraphics[width=1cm]{my_dir/x}
\end{document}
",
            ),
            ("my dir/x.png", &red),
            ("my dir/y.png", &red),
            ("my_dir/x.png", &blue),
        ]);

        let (submission, _, result) = run_cleaner(
            "renames_partial_collision_cleaned",
            project.path(),
            config(),
        );
        result.unwrap();

        assert!(is_pixel_identical(&submission));
    }

    /// Scans the project without compiling it and counts the renamable files.
    fn renamable_file_count(files: &[(&str, &[u8])], no_ignore: bool) -> usize {
        let project = write_project(files);
        let target = TempDir::with_prefix("alc-ng-test-").unwrap();
        let config = CleanerConfig {
            no_ignore,
            ..Default::default()
        };

        let mut submission = Submission::new(
            Arc::new(config),
            project.path(),
            target.path(),
            "latexmk",
            &vec![],
        )
        .unwrap();
        submission.scan().unwrap();
        submission.renamable_file_count()
    }

    #[test]
    fn counts_files_that_would_be_renamed() {
        let files: &[(&str, &[u8])] = &[
            ("main.tex", b""),
            ("a b.tex", b""),
            ("sub dir/c.tex", b""),
            ("x y.png", b""),
            ("x_y.png", b""),
        ];

        // `a b.tex` and `sub dir/c.tex`: `x y.png` is not renamed as `x_y.png` exists, and
        // directories do not count on their own. Files count whether the build uses them or not.
        assert_eq!(renamable_file_count(files, false), 2);
    }

    /// Ignored and hidden files never enter the cleaned project, so they are
    /// not counted; `no_ignore` scans them and counts them again.
    #[test]
    fn ignored_and_hidden_files_are_not_counted() {
        let files: &[(&str, &[u8])] = &[
            ("main.tex", b""),
            ("a b.tex", b""),
            ("ignored/x y.tex", b""),
            (".hid/y z.tex", b""),
            (".gitignore", b"ignored/\n"),
        ];

        // Only `a b.tex`: `ignored/` is gitignored and `.hid` is hidden.
        assert_eq!(renamable_file_count(files, false), 1);
        // With `no_ignore`, `ignored/x y.tex` and `.hid/y z.tex` are scanned too.
        assert_eq!(renamable_file_count(files, true), 3);
    }

    /// Renaming can be enabled after the scan, and `run` reuses the scan.
    #[test]
    fn renaming_can_be_enabled_after_the_scan() {
        let project = write_project(&[
            (
                "main.tex",
                br"\documentclass{article}
\begin{document}
\input{a b}
\end{document}
",
            ),
            ("a b.tex", b"Spaced.\n"),
        ]);
        let target = TempDir::with_prefix("alc-ng-test-").unwrap();

        let mut submission = Submission::new(
            Arc::new(CleanerConfig {
                rename_files: false,
                ..config()
            }),
            project.path(),
            target.path(),
            "latexmk",
            &vec![],
        )
        .unwrap();
        submission.scan().unwrap();
        // Files added after the scan are not picked up, as `run` does not scan again
        std::fs::write(project.path().join("late.tex"), b"late").unwrap();
        submission.enable_renaming();
        submission.run().unwrap();

        assert!(!submission.cache_path().join("late.tex").exists());
        assert!(target.path().join("a_b.tex").is_file());
        assert!(!target.path().join("a b.tex").exists());
        assert!(read(target.path().join("main.tex")).contains_slice(br"\input{a_b}"));
    }
    /// File names passed to custom commands, with the definitions in another file, an
    /// uncleaned package and `\graphicspath`.
    #[test]
    fn references_through_custom_commands_are_rewritten() {
        let red = png([200, 30, 30]);
        let blue = png([30, 30, 200]);
        let project = write_project(&[
            (
                "main.tex",
                br#"\documentclass{article}
\usepackage{graphicx}
\usepackage{figures}
\input{macros}
\graphicspath{{\figdir/}{more figs/}}
\begin{document}
\fig{my plot}{my plot}
\wide[1cm]{other plot}
\packagefig{my figs/my plot}
\includegraphics*[width=1cm]{my plot}
\includegraphics[width=1cm]{"other plot.png"}
\end{document}
"#,
            ),
            (
                "macros.tex",
                br"\newcommand{\figdir}{my figs}
% A comment
\newcommand{\fig}[2]{\includegraphics[width=1cm]{#1} #2}
\NewDocumentCommand{\wide}{O{2cm} m}{\includegraphics[width=#1]{#2.png}}
",
            ),
            (
                "figures.sty",
                br"\newcommand{\packagefig}[1]{\includegraphics[width=1cm]{#1}}
",
            ),
            ("my figs/my plot.png", &red),
            ("more figs/other plot.png", &blue),
        ]);

        let (submission, target, result) =
            run_cleaner("renames_custom_commands_cleaned", project.path(), config());
        result.unwrap();

        let main = String::from_utf8(read(target.join("main.tex"))).unwrap();
        for reference in [
            r"\graphicspath{{\figdir/}{more_figs/}}",
            r"\fig{my_plot}{my plot}",
            r"\wide[1cm]{other_plot}",
            r"\packagefig{my_figs/my_plot}",
            r"\includegraphics*[width=1cm]{my_plot}",
            r#"\includegraphics[width=1cm]{"other_plot.png"}"#,
        ] {
            assert!(main.contains(reference), "{reference} not in {main}");
        }
        let macros = read(target.join("macros.tex"));
        assert!(macros.contains_slice(br"\newcommand{\figdir}{my_figs}"));
        assert!(!macros.contains_slice(b"A comment"));

        assert!(submission.stats().grammar_errors.is_empty());
        assert!(is_pixel_identical(&submission));
    }
}

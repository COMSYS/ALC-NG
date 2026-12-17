mod common;

#[cfg(test)]
mod tests {
    use crate::common::{test_output_dir, write_project};

    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    const MAIN: &[u8] = br"\documentclass{article}
\begin{document}
Hello World!
\end{document}
";

    /// Runs the binary on `input`, writing to `target`, without a terminal.
    fn run_cli(input: &Path, target: &Path, extra: &[&str]) -> std::process::Output {
        let _ = std::fs::remove_dir_all(target);

        let mut command = Command::new(env!("CARGO_BIN_EXE_alc-ng"));
        command
            .arg(input)
            .arg(target)
            .args(extra)
            .stdin(Stdio::null());

        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(command.output()));
        receiver
            .recv_timeout(Duration::from_secs(300))
            .expect("alc-ng did not finish, is it waiting for input?")
            .unwrap()
    }

    /// `--no-ignore` makes the scan include files that git would ignore.
    #[test]
    fn no_ignore_flag_includes_ignored_files() {
        let project = write_project(&[
            ("main.tex", MAIN),
            (".gitignore", b"anc/\n"),
            ("anc/data.txt", b"data"),
        ]);

        let target_default = test_output_dir().join("cli_skip_default_cleaned");
        let target_no_ignore = test_output_dir().join("cli_skip_no_ignore_cleaned");

        let output = run_cli(project.path(), &target_default, &["--skip-watermark"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!target_default.join("anc").exists());

        let output = run_cli(
            project.path(),
            &target_no_ignore,
            &["--skip-watermark", "--no-ignore"],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read(target_no_ignore.join("anc/data.txt")).unwrap(),
            b"data"
        );
    }

    /// Without a terminal (e.g. in CI), `--tar` must not ask whether to rename files,
    /// which would block forever, and keeps the file names.
    #[test]
    fn tar_without_terminal_does_not_prompt() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let target = test_output_dir().join("cli_no_prompt_cleaned");
        let tar = test_output_dir().join("cli_no_prompt.tar.gz");
        let _ = std::fs::remove_dir_all(&target);

        let mut command = Command::new(env!("CARGO_BIN_EXE_alc-ng"));
        command
            .arg(root.join("tests/spaces"))
            .arg(&target)
            .arg("--tar")
            .arg(&tar)
            .arg("--skip-watermark")
            .stdin(Stdio::null());

        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(command.output()));
        let output = receiver
            .recv_timeout(Duration::from_secs(300))
            .expect("alc-ng did not finish, is it waiting for input?")
            .unwrap();

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(target.join("main paper.tex").is_file());
        assert!(!target.join("main_paper.tex").exists());

        std::fs::remove_file(&tar).unwrap();
    }
}

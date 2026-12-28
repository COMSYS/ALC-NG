use anyhow::{Context, Result, bail};
use flate2::{Compression, write::GzEncoder};
use log::{error, info, trace, warn};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::{File, FileTimes},
    io::{IsTerminal as _, Write},
    ops::Not,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
};
use temp_dir::TempDir;

use crate::{
    arxiv::{FileUsage, ZeroZeroReadMe},
    cleaner::{
        config::CleanerConfig,
        file_references::{ReferencingFile, rewrite_references},
        file_renames::FileRenames,
        submission::{
            comment_commands::CommentCommands,
            deletion_stats::DeletionStats,
            if_trace::{IfTrace, PROBE_NAME, TRACE_EXTENSION, inject_probe},
            parsed_file::ParsedFile,
        },
    },
    compare::{PageDiffs, PixelPerfect},
    exif_tool,
    helper::{SourceFile, find_mains, find_referenced_bsts, project_walker},
    parsing::parse,
    progress::CompilationSpinner,
};

pub mod comment_commands;
pub mod deletion_stats;
pub mod directives;
pub mod if_trace;
pub mod parsed_file;

type CompareResult = Result<HashMap<String, Option<PageDiffs>>>;

/// How a file of the submission is copied into the cleaned output directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyMode {
    /// Copied unchanged, as requested by the 00Readme.
    Raw,
    /// Copied unchanged, as it is an ancillary file.
    Ancillary,
    /// Copied cleaned, as it is used in the build.
    Cleaned,
    /// Not copied, as requested by the 00Readme.
    Ignored,
    /// Not copied, as it is not used in the build.
    Unused,
}

/// This struct contains all information needed to clean a LaTeX project.
pub struct Submission {
    /// Configuration of the cleaner. Defines how to handle cases and defines behavior.
    cleaner_config: Arc<CleanerConfig>,
    /// The input directory of the latex project.
    input_path: PathBuf,
    /// A directory that will contain the cleaned latex project.
    target_path: PathBuf,
    /// A temporary directory that is used to determine used files. This uses `TempDir` to create a temporary directory and ensures it is deleted when the struct is dropped.
    cache_path: TempDir,
    /// Potentially store a parsed 00readme.
    zzrm: Option<ZeroZeroReadMe>,
    /// HashSet that stores all initial files that are part of the project.
    initial_file_list: HashSet<ParsedFile>,
    /// Files recorded as inputs during the process.
    recorder_inputs: HashSet<SourceFile>,
    /// Files recorded as outputs during the process.
    recorder_outputs: HashSet<SourceFile>,
    /// Map storing the output of the compilation process for each potential main file.
    latex_output: HashMap<SourceFile, std::io::Result<Output>>,
    /// List of bib files that were referenced in the log output during the compilation process of latexmk. A .bib file that is compiled by bibtex during latexmk is not listed in the recorder option of pdflatex.
    latexmk_referenced_bibs: HashSet<SourceFile>,
    /// List of bst style files that were referenced in the log output during the compilation process of latexmk. A .bst file that is used by bibtex during latexmk is not listed in the recorder option of pdflatex.
    latexmk_referenced_bsts: HashSet<SourceFile>,
    /// A set of possible latex files that contain text hinting at them being a main tex file.
    possible_main_files: HashSet<SourceFile>,
    /// The command used to compile the LaTeX document.
    latex_cmd: String,
    /// Additional parameters passed to the LaTeX compiler.
    latex_parameters: Vec<String>,
    /// Store grammar errors
    pub grammar_errors: Vec<String>,
    /// Store deleted string
    pub deletion_stats: DeletionStats,
    /// Files that are renamed in the cleaned project (spaces replaced by underscores).
    file_renames: FileRenames,
    /// Values of custom conditionals across files, traced while compiling.
    if_trace: IfTrace,
    /// Relative paths of the files that the scan of the input project found.
    /// `None` until [`Self::scan`] has run.
    scanned_files: Option<Vec<PathBuf>>,
    /// Whether files are renamed in the cleaned project. Initialized from
    /// [`CleanerConfig::rename_files`], see [`Self::enable_renaming`].
    rename_files: bool,
}

impl Submission {
    /// Creates a new `Submission` instance.
    ///
    /// This function sets up all the necessary paths, creates a temporary cache
    /// directory, attempts to read a `00Readme` file from the input folder, and
    /// prepares the internal data structures used during the cleaning process.
    ///
    /// # Parameters
    /// - `input_path`: Path to the original LaTeX project directory.
    /// - `target_path`: Path where the cleaned project will be written.
    /// - `latex_cmd`: LaTeX compiler executable (e.g., `"pdflatex"`).
    /// - `latex_parameters`: Additional command line arguments for the compiler.
    ///
    /// # Returns
    /// A `Result<Self>` containing the fully initialized `Submission` on success,
    /// or an error if any of the required filesystem operations fail.
    ///
    /// # Notes
    /// - The function attempts to read a `00Readme` file; if it cannot be
    ///   obtained, a warning is logged and the field is set to `None`.
    /// - Both `target_path` and the temporary cache directory are created
    ///   if they do not already exist.
    pub fn new(
        cleaner_config: Arc<CleanerConfig>,
        input_path: impl AsRef<Path>,
        target_path: impl AsRef<Path>,
        latex_cmd: &str,
        latex_parameters: &Vec<String>,
    ) -> Result<Self> {
        use std::fs::create_dir_all;

        trace!(
            "Initializing Submission with input_path: {:?}",
            input_path.as_ref()
        );
        trace!("Target path: {:?}", target_path.as_ref());
        trace!("LaTeX command: {}", latex_cmd);
        trace!("LaTeX parameters: {:?}", latex_parameters);

        // Create a temporary directory for caching files during the cleaning process.
        let cache_dir =
            TempDir::with_prefix("alc-ng_").context("Could not obtain a temporary directory.")?;
        trace!("Created temporary cache directory: {:?}", cache_dir.path());

        // Convert the input and target paths to owned `PathBuf`s for later use.
        let input_path = input_path.as_ref().to_path_buf();
        let target_path = target_path.as_ref().to_path_buf();

        // Attempt to read a 00Readme file from the input folder.
        // If not present or an error occurs, log the information and set `zzrm` to `None`.
        trace!(
            "Attempting to parse 00Readme file (no_zzrm config: {})",
            cleaner_config.no_zzrm
        );
        let zzrm = match cleaner_config
            .no_zzrm
            .not()
            .then(|| ZeroZeroReadMe::new_from_folder(&input_path))
        {
            Some(Ok(zzrm)) => {
                trace!("Successfully parsed 00Readme file");
                Some(zzrm)
            }
            None => {
                trace!("00Readme parsing skipped (no_zzrm is enabled)");
                None
            }
            Some(Err(e)) => {
                info!(
                    "00Readme could not be obtained due to the following reason: {}",
                    e
                );
                None
            }
        };

        if let Some(zzrm) = &zzrm {
            info!(
                "00Readme found at: {}",
                zzrm.path
                    .strip_prefix(&input_path)
                    .unwrap_or(&zzrm.path)
                    .display()
            );
        }

        // Ensure the output directory exists; create it if it does not.
        create_dir_all(&target_path).context("Failed to create output directory")?;
        trace!("Created/verified target directory: {:?}", target_path);

        // Ensure the temporary cache directory exists.
        create_dir_all(&cache_dir).context("Faild to create cache directory")?;
        trace!("Created/verified cache directory: {:?}", cache_dir.path());

        Ok(Self {
            rename_files: cleaner_config.rename_files,
            cleaner_config,
            input_path,
            target_path,
            cache_path: cache_dir,
            zzrm,
            initial_file_list: HashSet::new(),
            recorder_inputs: HashSet::new(),
            recorder_outputs: HashSet::new(),
            latex_output: HashMap::new(),
            latexmk_referenced_bibs: HashSet::new(),
            latexmk_referenced_bsts: HashSet::new(),
            possible_main_files: HashSet::new(),
            latex_cmd: latex_cmd.to_string(),
            latex_parameters: latex_parameters.clone(),
            grammar_errors: Vec::new(),
            deletion_stats: DeletionStats::default(),
            file_renames: FileRenames::default(),
            if_trace: IfTrace::default(),
            scanned_files: None,
        })
    }

    /// Returns a set of main source files to compile.
    ///
    /// If a `00Readme` was successfully parsed (`zzrm` is `Some`) and declares
    /// top‑level files, these are used as the main files. Otherwise,
    /// the set of possible main files discovered earlier is returned.
    pub fn get_mains(&self) -> HashSet<SourceFile> {
        // If a 00Readme declares top‑level files, use them.
        if let Some(zzrm) = &self.zzrm
            && zzrm.declares_top_level_files()
        {
            return zzrm.top_level_files(&self.cache_path);
        }

        // No 00Readme or one that only sets global options (e.g. `nostamp`),
        // fall back to the previously found possible mains.
        self.possible_main_files.clone()
    }

    /// Scans the input project and copies it into the cache.
    ///
    /// [`Self::run`] does this on its own. Call it beforehand to inspect the
    /// project (see [`Self::renamable_file_count`]) before it is cleaned; the
    /// project is only scanned once.
    ///
    /// # Errors
    /// Fails if the 00README declares a file that the scan skipped.
    pub fn scan(&mut self) -> Result<()> {
        if self.scanned_files.is_none() {
            self.create_caches();
        }

        // A declared file that the scan skipped would silently break the
        // compilation, so stop before anything is compiled.
        self.check_declared_files_not_skipped()
    }

    /// Counts the scanned files that renaming would affect, i.e. files whose
    /// path contains spaces. Returns 0 before [`Self::scan`] has run.
    ///
    /// Files count whether the build uses them or not, as this is not known
    /// before the project is compiled.
    pub fn renamable_file_count(&self) -> usize {
        FileRenames::new(self.scanned_files.iter().flatten().map(PathBuf::as_path))
            .iter()
            .count()
    }

    /// Enables renaming even if [`CleanerConfig::rename_files`] is not set.
    /// Has to be called before [`Self::run`].
    pub fn enable_renaming(&mut self) {
        self.rename_files = true;
    }

    /// Creates a temporary cache of the project by copying all input files into
    /// a temporary directory while building an internal list of parsed files.
    ///
    /// The scan is ripgrep-style: entries that git would ignore and hidden
    /// files (including `.git`) are skipped and never enter the cache, unless
    /// `no_ignore` is set.
    fn create_caches(&mut self) {
        use std::fs::{copy, create_dir_all};

        trace!(
            "Starting cache creation from input path: {:?}",
            self.input_path
        );

        // Walk the project, skipping what git would ignore and hidden files
        // (ripgrep-style), or every entry with `no_ignore`.
        let walker = project_walker(&self.input_path, self.cleaner_config.no_ignore);

        if !self.cleaner_config.no_ignore {
            info!("Ignored and hidden files are skipped; re-run with --no-ignore to include them");
        }

        let entries: Vec<_> = walker
            // Filter out entries that failed to read, logging any errors.
            .filter_map(|entry| match entry {
                Ok(entry) => {
                    // Errors while reading ignore files are attached to the
                    // entry that was yielded; surface them instead of dropping
                    // them silently.
                    if let Some(err) = entry.error() {
                        warn!("Error while scanning {:?}: {}", entry.path(), err);
                    }
                    Some(entry)
                }
                Err(e) => {
                    error!("Error reading directory entry {:?}", e);
                    None
                }
            })
            .collect();

        self.scanned_files = Some(
            entries
                .iter()
                .filter(|entry| {
                    entry
                        .file_type()
                        .is_some_and(|file_type| file_type.is_file())
                })
                .filter_map(|entry| entry.path().strip_prefix(&self.input_path).ok())
                .map(PathBuf::from)
                .collect(),
        );

        // Build the list of initial files by walking the directory tree,
        // copying files into the cache, and creating ParsedFile instances.
        let _: Vec<_> = entries
            .into_iter()
            // Process directories separately: ensure the corresponding cache
            // directories exist, but do not add them to the file list.
            .filter_map(|entry| {
                if entry.path().is_dir() {
                    let relative_path = match entry.path().strip_prefix(&self.input_path) {
                        Ok(p) => p,
                        Err(e) => {
                            warn!(
                                "Failed to strip prefix {:?} from directory path {:?} while copying to cache: {}",
                                self.input_path, entry.path(), e
                            );
                            return None;
                        }
                    };

                    let target = self.cache_path.path().join(relative_path);
                    if let Err(err) = create_dir_all(target).context("Failed to create directory") {
                        error!("Failed to create directory: {}", err);
                    }

                    None
                } else {
                    Some(entry)
                }
            })
            // For files: copy them into the cache and create a ParsedFile.
            .map(|entry| -> anyhow::Result<()> {
                let relative_path = entry
                    .path()
                    .strip_prefix(&self.input_path)
                    .context("Failed to strip prefix")?;

                let target = self.cache_path.path().join(relative_path);

                let full_path = entry
                    .path()
                    .canonicalize()
                    .context("Failed to canonicalize path")?;

                if full_path.is_file() {
                    let _ = copy(&full_path, &target).context(format!(
                        "Failed to copy file from {:?} to {:?}",
                        full_path, target,
                    ))?;

                    trace!("Processing file: {:?}", entry.path());
                }

                Ok(())
            })
            // Ignore any errors from ParsedFile construction, logging them.
            .filter_map(|v| match v {
                Ok(v) => Some(v),
                Err(err) => {
                    error!("Error while copying file: {:?}", err);
                    None
                }
            })
            // Collect the resulting ParsedFile objects into a HashSet.
            .collect();
    }

    /// Bails if the 00README declares a file that the scan skipped.
    ///
    /// A declared file that git ignores or that is hidden never enters the
    /// cache, so the compilation would silently miss it. Whether the ignore
    /// rules are intended cannot be known, so the run stops with a hint
    /// instead of producing an archive that is missing declared files.
    ///
    /// The paths are looked up in the cache instead of being compared to the
    /// scanned paths, so that the file system resolves spellings such as
    /// `./main.tex`. With `no_ignore` nothing is skipped.
    fn check_declared_files_not_skipped(&self) -> Result<()> {
        if self.cleaner_config.no_ignore {
            return Ok(());
        }

        for declared in self.zzrm.iter().flat_map(|zzrm| zzrm.sources.keys()) {
            // A file that is not in the project at all is not the scan's
            // doing; missing files are reported by the compilation.
            if self.input_path.join(declared).exists()
                && !self.cache_path.path().join(declared).exists()
            {
                bail!(
                    "The 00README declares {:?}, but the scan skipped it because it \
                     is ignored or hidden (git rules apply). Re-run with --no-ignore \
                     to include ignored files in the scan",
                    declared
                );
            }
        }

        Ok(())
    }

    fn set_inital_file_list(&mut self) {
        use walkdir::WalkDir;

        let walker = WalkDir::new(self.cache_path.path());

        self.initial_file_list = walker
            // Filter out entries that failed to read, logging any errors.
            .into_iter()
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry),
                Err(e) => {
                    error!("Error reading directory entry {:?}", e);
                    None
                }
            })
            // Process directories separately: ensure the corresponding cache
            // directories exist, but do not add them to the file list.
            .filter_map(|entry| {
                if entry.path().is_dir() {
                    None
                } else {
                    Some(entry)
                }
            })
            // For files: copy them into the cache and create a ParsedFile.
            .map(|entry| {
                let full_path = entry
                    .path()
                    .canonicalize()
                    .context("Failed to canonicalize path")?;

                ParsedFile::new(
                    self.cleaner_config.clone(),
                    full_path,
                    self.cache_path.path(),
                    &self.input_path,
                )
                .context("Failed to create ParsedFile instance")
            })
            // Ignore any errors from ParsedFile construction, logging them.
            .filter_map(|v| match v {
                Ok(v) => Some(v),
                Err(err) => {
                    error!("Error while parsing file: {:?}", err);
                    None
                }
            })
            // Collect the resulting ParsedFile objects into a HashSet.
            .collect();
    }

    /// Loads a probe at the start of each main file in the cache, which writes the values of
    /// the custom conditionals of the project whenever a file is loaded, see [`IfTrace`].
    fn prepare_if_trace(&mut self) {
        let names = self
            .initial_file_list
            .iter()
            .filter_map(|parsed| match parsed {
                ParsedFile::LatexLike(file) => Some(file.conditional_names()),
                _ => None,
            })
            .flatten();
        self.if_trace = IfTrace::new(names);

        if self.if_trace.names().is_empty() {
            trace!("No custom conditionals to trace");
            return;
        }

        let probe = self.if_trace.probe();
        for main in self.get_mains() {
            let inject = || -> Result<()> {
                let directory = main
                    .full()
                    .parent()
                    .context("The main file has no parent directory")?;
                let probe_path = directory.join(format!("{PROBE_NAME}.tex"));
                if probe_path.exists() {
                    bail!("{} already exists", probe_path.display());
                }

                std::fs::write(&probe_path, &probe)?;
                let content = std::fs::read(main.full())?;
                std::fs::write(main.full(), inject_probe(&content))?;
                Ok(())
            };

            if let Err(err) = inject() {
                warn!(
                    "Could not trace custom conditionals of {}: {err}. Conditionals are evaluated per file.",
                    main.relative().display()
                );
                self.if_trace.mark_incomplete();
            }
        }
    }

    /// Reads the values of custom conditionals written by the probe while compiling.
    fn read_if_traces(&mut self) {
        if self.if_trace.names().is_empty() || !self.if_trace.is_complete() {
            return;
        }

        for main in self.get_mains() {
            let path = main.full().with_extension(TRACE_EXTENSION);
            match std::fs::read_to_string(&path) {
                Ok(trace) => self.if_trace.add_main(main.full(), &trace),
                Err(err) => {
                    // E.g. LaTeX older than 2020-10, which lacks the file hooks
                    warn!(
                        "Could not read the values of custom conditionals traced while compiling {} ({err}). Conditionals are evaluated per file.",
                        main.relative().display()
                    );
                    self.if_trace.mark_incomplete();
                }
            }
        }

        if !self.if_trace.is_complete() {
            return;
        }

        // Conditionals in definitions depend on where the defined commands are used
        for parsed in &self.initial_file_list {
            if let ParsedFile::LatexLike(file) = parsed {
                self.if_trace
                    .add_preamble_commands(file.source_file.full(), &file.original_content);
            }
        }
    }

    /// Compiles the identified LaTeX main files and records the compiler output.
    fn compile(&mut self) {
        use std::process::{Command, Stdio};

        let main_files = self.get_mains();

        // Build a vector of (main_file, command) tuples for each LaTeX main file.
        // Each command is configured with the compiler executable, flags,
        // additional parameters, the path to the main file, and output piping.
        let commands: Vec<_> = main_files
            .iter()
            .map(|file| {
                let mut cmd = Command::new(&self.latex_cmd);

                // Run in batch mode, record used files, and output PDF.
                cmd.args([
                    "-cd",
                    "-f",
                    "-pdf",
                    "-interaction=nonstopmode",
                    "-synctex=1",
                    "-recorder",
                ]);

                // Append any additional LaTeX compiler arguments.
                cmd.args(&self.latex_parameters);

                // Target the main TeX file.
                cmd.arg(file.full());

                // Execute the command in the cache directory.
                cmd.current_dir(&self.cache_path);

                // Capture stdout and stderr for storage.
                cmd.stdout(Stdio::piped());
                cmd.stderr(Stdio::piped());

                // Return a clone of the file reference along with its command.
                (file.clone(), cmd)
            })
            .collect();

        // If no commands were created, log a warning to indicate a missing main file.
        if commands.is_empty() {
            warn!("No LaTeX commands to run. Either no main files found or 00readme is empty.");
            return;
        }

        // Execute each command with a spinner, collecting the resulting Output
        // into the `latex_output` map. The map key is the main file; the value
        // is the Result of the command execution. The subprocess output is
        // streamed live into the spinner while it is captured for later use.
        let spinner = CompilationSpinner::new(commands.len());

        self.latex_output = commands
            .into_iter()
            .map(|(main_file, mut cmd)| {
                spinner.update(&main_file.relative().display().to_string());
                let result = spinner.run_piped(&mut cmd);
                match &result {
                    Ok(output) => {
                        if output.status.success() {
                            trace!("Compilation successful for {:?}", main_file.relative());
                        } else {
                            warn!(
                                "Compilation failed for {:?} with status: {}",
                                main_file.relative(),
                                output.status
                            );
                        }
                    }
                    Err(e) => {
                        error!(
                            "Failed to execute compilation for {:?}: {}",
                            main_file.relative(),
                            e
                        );
                    }
                }
                (main_file, result)
            })
            .collect();

        spinner.finish();
        self.print_compile_failures();
    }

    /// Print stdout/stderr of failed compilations.
    ///
    /// If `verbose` is enabled, prints full output to stdout unconditionally.
    /// Otherwise, asks the user via a y/n prompt whether to show the output.
    fn print_compile_failures(&self) {
        let has_failures = self
            .latex_output
            .values()
            .any(|r| r.as_ref().is_ok_and(|o| o.status.code() != Some(0)));

        if !has_failures {
            return;
        }

        if self.cleaner_config.verbose {
            self.print_failed_output();
        } else {
            use dialoguer::Confirm;
            let should_show = if std::io::stdin().is_terminal() {
                Confirm::new()
                    .with_prompt("LaTeX compilation failed. Show full compiler output?")
                    .default(false)
                    .interact()
                    .unwrap_or(false)
            } else {
                // Not a TTY (CI, piped input) — show output directly
                true
            };

            if should_show {
                self.print_failed_output();
            }
        }
    }

    /// Print the stdout/stderr of all failed compilations to stdout.
    fn print_failed_output(&self) {
        for (main_file, result) in &self.latex_output {
            if let Ok(output) = result {
                if !output.status.success() {
                    let _ = writeln!(
                        std::io::stdout(),
                        "\n=== Compilation failed: {} ===",
                        main_file.relative().display()
                    );
                    let _ = std::io::stdout().flush();

                    if !output.stdout.is_empty() {
                        let _ = writeln!(
                            std::io::stdout(),
                            "--- stdout ---\n{}\n---",
                            String::from_utf8_lossy(&output.stdout)
                        );
                        let _ = std::io::stdout().flush();
                    }

                    if !output.stderr.is_empty() {
                        let _ = writeln!(
                            std::io::stdout(),
                            "--- stderr ---\n{}\n---",
                            String::from_utf8_lossy(&output.stderr)
                        );
                        let _ = std::io::stdout().flush();
                    }
                }
            } else if let Err(e) = result {
                let _ = writeln!(
                    std::io::stdout(),
                    "\n=== Failed to execute compilation for {}: {} ===",
                    main_file.relative().display(),
                    e
                );
                let _ = std::io::stdout().flush();
            }
        }
    }

    /// Detects BibTeX references that were not captured by the LaTeX recorder.
    ///
    /// The function analyzes the stdout of each successful LaTeX compilation and
    /// extracts referenced .bib files that appear in the log output.
    pub fn determine_latexmk_bib_references(&mut self) {
        use crate::helper::find_referenced_bibs;

        trace!("Detecting BibTeX references from latexmk output");

        self.latexmk_referenced_bibs = self
            .latex_output
            .iter()
            .filter_map(|(main_file, o)| match o.as_ref() {
                Ok(output) => Some(output), // keep only successful outputs
                Err(e) => {
                    warn!(
                        "Skipping latexmk output for {:?} while detecting bib references: {}",
                        main_file.relative(),
                        e
                    );
                    None
                }
            })
            .map(|o| String::from_utf8_lossy(&o.stdout[..])) // decode stdout as UTF-8 lossily
            .flat_map(|content| find_referenced_bibs(content.as_ref(), &self.cache_path)) // find bib files in the output
            .collect(); // gather into a HashSet

        self.latexmk_referenced_bsts = self
            .latex_output
            .iter()
            .filter_map(|(main_file, o)| match o.as_ref() {
                Ok(output) => Some(output), // keep only successful outputs
                Err(e) => {
                    warn!(
                        "Skipping latexmk output for {:?} while detecting bst references: {}",
                        main_file.relative(),
                        e
                    );
                    None
                }
            })
            .map(|o| String::from_utf8_lossy(&o.stdout[..])) // decode stdout as UTF-8 lossily
            .flat_map(|content| find_referenced_bsts(content.as_ref(), &self.cache_path)) // find bib files in the output
            .collect(); // gather into a HashSet

        trace!(
            "Found {} BibTeX file(s) referenced in latexmk output",
            self.latexmk_referenced_bibs.len()
        );
        trace!(
            "Found {} BibTeX style file(s) referenced in latexmk output",
            self.latexmk_referenced_bsts.len()
        );
    }

    /// Parses .fls recorder files to collect input and output files used during the build.
    fn process_recorder_files(&mut self) -> Result<()> {
        use crate::helper::parse_fls;
        use glob::glob;

        trace!("Processing .fls recorder files");
        let full_cache_path = self.cache_path.path().canonicalize()?;
        trace!("Cache path: {:?}", full_cache_path);

        // Find all .fls files in the cache directory, parse them, and collect
        // their inputs and outputs into separate HashSets
        let pattern = format!("{}/*.fls", full_cache_path.to_string_lossy());
        let (inputs, outputs) = glob(&pattern)
            // Convert any glob errors into an anyhow error for better context
            .map_err(|e| anyhow::anyhow!("Failed to create glob pattern: {}", e))?
            // Ignore any failed glob entries
            .filter_map(|p| match p {
                Ok(p) => Some(p),
                Err(e) => {
                    warn!(
                        "Failed to resolve glob entry for pattern {:?}: {}",
                        pattern, e
                    );
                    None
                }
            })
            // Parse each .fls file; discard any that fail to parse
            .filter_map(|p| match parse_fls(&p, &full_cache_path) {
                Ok(v) => Some(v),
                Err(e) => {
                    warn!("Failed to parse recorder file {:?}: {}", p, e);
                    None
                }
            })
            // Accumulate the resulting input and output sets
            .fold(
                (HashSet::new(), HashSet::new()),
                |(mut acc_i, mut acc_o), (i, o)| {
                    acc_i.extend(i);
                    acc_o.extend(o);
                    (acc_i, acc_o)
                },
            );

        // Store the collected recorder inputs and outputs on the struct for later use
        self.recorder_inputs = inputs;
        self.recorder_outputs = outputs;

        trace!(
            "Recorder processing complete: {} input files, {} output files",
            self.recorder_inputs.len(),
            self.recorder_outputs.len()
        );

        trace!("Copy and clean phase completed");
        Ok(())
    }

    /// Determines which files are renamed in the cleaned project.
    ///
    /// arXiv replaces spaces in file names with underscores, which breaks references
    /// to these files. Thus, if renaming is enabled, we rename
    /// them ourselves and rewrite the references.
    fn determine_file_renames(&mut self) {
        if !self.rename_files {
            return;
        }

        self.file_renames = FileRenames::new(
            self.initial_file_list
                .iter()
                .map(|f| f.source_file())
                // Generated .bbl files are copied as well
                .chain(
                    self.recorder_inputs
                        .iter()
                        .filter(|f| matches!(f.extension(), Some(x) if x == "bbl")),
                )
                .map(|f| f.relative().as_path()),
        );

        let mut renames: Vec<_> = self.file_renames.iter().collect();
        renames.sort();
        for (original, renamed) in renames {
            info!("Renaming {} to {}", original.display(), renamed.display());
        }
    }

    /// Returns the path a file is written to in the cleaned project.
    fn target_path_of(&self, file: &SourceFile) -> PathBuf {
        self.target_path
            .join(self.file_renames.target(file.relative()))
    }

    /// Determines how a file is copied into the cleaned output directory.
    /// Considers the file usage defined in the 00Readme.
    fn copy_mode(&self, parsed: &ParsedFile, all_used: &HashSet<&SourceFile>) -> CopyMode {
        use std::path::Component;

        let zzrm_usage = if let Some(zzrm) = &self.zzrm
            && let Some(zzrm_source) = zzrm.sources.get(
                &parsed
                    .source_file()
                    .relative()
                    .to_string_lossy()
                    .to_string(),
            ) {
            zzrm_source.usage.as_ref()
        } else {
            None
        };

        let is_anc_file = parsed.source_file().relative().components().next()
            == Some(Component::Normal(OsStr::new("anc")));

        // Only copy files that are actually used in the build.
        match (
            all_used.contains(parsed.source_file()),
            zzrm_usage,
            is_anc_file,
        ) {
            (_, Some(FileUsage::Include), _) => CopyMode::Raw,
            (_, _, true) => CopyMode::Ancillary,
            (_, Some(FileUsage::TopLevel), _) | (true, _, _) => CopyMode::Cleaned,
            (_, Some(FileUsage::Ignore), _) => CopyMode::Ignored,
            (false, _, _) => CopyMode::Unused,
        }
    }

    /// Rewrites the references to renamed files in all files of the cleaned project.
    /// Returns the new content of the files that change.
    fn rewrite_file_references(
        &self,
        copy_modes: &[(&ParsedFile, CopyMode)],
    ) -> HashMap<SourceFile, Vec<u8>> {
        if self.file_renames.is_empty() {
            return HashMap::new();
        }

        // Class and package files are not parsed yet, unless they are cleaned
        let class_files: Vec<_> = copy_modes
            .iter()
            .filter(|(_, mode)| !matches!(mode, CopyMode::Ignored | CopyMode::Unused))
            .filter_map(|(parsed, _)| match parsed {
                ParsedFile::Other(file) if file.is_class_file() => Some(&file.source_file),
                _ => None,
            })
            .filter_map(|source_file| {
                let parsed = std::fs::read(source_file.full())
                    .ok()
                    .and_then(|content| parse(&content).map(|tree| (source_file, content, tree)));
                if parsed.is_none() {
                    warn!(
                        "Could not update references to renamed files in {}",
                        source_file.relative().display()
                    );
                }
                parsed
            })
            .collect();

        let (source_files, contents): (Vec<_>, Vec<_>) = copy_modes
            .iter()
            .filter(|(_, mode)| !matches!(mode, CopyMode::Ignored | CopyMode::Unused))
            .filter_map(|(parsed, _)| match parsed {
                ParsedFile::LatexLike(file) => Some((
                    &file.source_file,
                    (file.original_content.as_slice(), &file.tree),
                )),
                _ => None,
            })
            .chain(
                class_files
                    .iter()
                    .map(|(source_file, content, tree)| (*source_file, (content.as_slice(), tree))),
            )
            .unzip();

        let filenames: Vec<_> = source_files
            .iter()
            .map(|file| file.relative().display().to_string())
            .collect();
        let files: Vec<_> = contents
            .iter()
            .zip(&filenames)
            .map(|((content, tree), filename)| ReferencingFile {
                content,
                root: tree.root_node(),
                filename,
            })
            .collect();

        source_files
            .iter()
            .zip(rewrite_references(&files, &self.file_renames))
            .filter_map(|(file, rewritten)| Some(((*file).clone(), rewritten?)))
            .collect()
    }

    /// Copies only the files that were actually used during the build into the cleaned output directory.
    ///
    /// Unused files are omitted. Additionally, all `.bbl` files produced by BibTeX are preserved.
    fn copy_and_clean(&mut self) -> Result<()> {
        use std::fs::create_dir_all;

        trace!("Starting copy and clean phase");
        trace!(
            "Initial file list contains {} files",
            self.initial_file_list.len()
        );

        // Gather all files that are required by the LaTeX build:
        // recorder inputs and bib references from latexmk.
        let all_used: HashSet<_> = self
            .recorder_inputs
            .union(&self.latexmk_referenced_bibs)
            .chain(&self.latexmk_referenced_bsts)
            .collect();
        trace!("Total files marked as used: {}", all_used.len());

        // Iterate over every file that was initially present in the source tree.
        trace!(
            "Processing {} files from initial list",
            self.initial_file_list.len()
        );

        let copy_modes: Vec<_> = self
            .initial_file_list
            .iter()
            .map(|parsed| (parsed, self.copy_mode(parsed, &all_used)))
            .collect();

        // Comment commands are determined from all LaTeX files of the cleaned project,
        // as they may be defined in one file and invoked in another.
        let latex_files: Vec<_> = copy_modes
            .iter()
            .filter_map(|(parsed, mode)| match (parsed, mode) {
                (
                    ParsedFile::LatexLike(file),
                    CopyMode::Raw | CopyMode::Ancillary | CopyMode::Cleaned,
                ) => Some((file, file.cleaning_name())),
                _ => None,
            })
            .collect();
        let if_states: Vec<_> = latex_files
            .iter()
            .map(|(file, _)| self.if_trace.state(file.source_file.full()))
            .collect();
        let analyzed_files: Vec<_> = latex_files
            .iter()
            .zip(&if_states)
            .map(|((file, filename), if_state)| file.analyzed(filename, if_state.as_ref()))
            .collect();
        let comment_commands =
            CommentCommands::analyze(&analyzed_files, self.cleaner_config.clone());

        let rewritten_files = self.rewrite_file_references(&copy_modes);

        for (parsed, mode) in copy_modes {
            let rewritten = rewritten_files.get(parsed.source_file()).map(Vec::as_slice);

            match mode {
                CopyMode::Raw | CopyMode::Ancillary | CopyMode::Cleaned => {
                    if mode == CopyMode::Ancillary {
                        trace!(
                            "Including file {} as it is an ancillary file",
                            parsed.source_file().relative().display()
                        );
                    }

                    let target = self.target_path_of(parsed.source_file());
                    // Ensure the parent directory exists before writing.
                    if let Some(parent) = target.parent() {
                        create_dir_all(parent)
                            .context(format!("Could not create directory {}", parent.display()))?;
                    }

                    if mode == CopyMode::Cleaned {
                        parsed.copy_cleaned_to(
                            &target,
                            &mut self.deletion_stats,
                            rewritten,
                            &comment_commands,
                            &self.if_trace,
                        )?;
                    } else {
                        parsed.copy_raw_to(&target, rewritten)?;
                    }
                }
                CopyMode::Ignored => {
                    trace!(
                        "Ignoring file {} due to 00Readme",
                        parsed.source_file().relative().display()
                    );
                }
                CopyMode::Unused => {
                    trace!(
                        "File {} is not used in the build",
                        parsed.source_file().relative().display()
                    );
                    self.deletion_stats
                        .files_deleted
                        .push(parsed.source_file().relative().display().to_string());
                }
            }
        }

        // Copy all .bbl files that were used during the LaTeX build into the cleaned output directory.
        // These files are typically generated by BibTeX and need to be preserved.
        for file in self
            .recorder_inputs
            .iter()
            .filter(|v| matches!(v.extension(), Some(x) if x == "bbl"))
        {
            use std::fs::copy;

            // Determine the destination path for the backup file in the cleaned target directory.
            let target = self.target_path_of(file);
            // Copy the original .bbl file to the target location
            copy(file.full(), &target)
                .context(format!("Could not backup file {}", target.display()))?;
        }

        if !self.cleaner_config.skip_watermark {
            for file in &self.possible_main_files {
                let target = self.target_path_of(file);
                let version = env!("CARGO_PKG_VERSION");
                let watermark = format!(
                    "\n% Processed with alc-ng ({}) (https://github.com/COMSYS/ALC-NG)",
                    version
                );

                let handle = std::fs::OpenOptions::new()
                    .append(true)
                    .create(false)
                    .open(target);

                if let Ok(mut handle) = handle {
                    handle.write_all(watermark.as_bytes())?;
                }

                trace!("Added watermark to {:?}", file.relative());
            }
        }

        Ok(())
    }

    /// Provides access to the map of LaTeX compilation outputs for each main file.
    pub fn latex_output(&self) -> &HashMap<SourceFile, std::io::Result<Output>> {
        &self.latex_output
    }

    /// Returns a reference to the optional parsed `00Readme` file.
    pub fn zzrm(&self) -> &Option<ZeroZeroReadMe> {
        &self.zzrm
    }

    fn scramble_timestamps(&self) -> Result<()> {
        use std::time::{Duration, SystemTime};
        use walkdir::WalkDir;

        #[cfg(target_os = "windows")]
        {
            info!("Scrambling timestamps on windows files is not supported");
            return Ok(());
        }

        let walker = WalkDir::new(&self.target_path).into_iter();

        let ts = SystemTime::now()
            .checked_sub(Duration::from_secs(fastrand::u64(10000000..100000000)))
            .ok_or_else(|| anyhow::anyhow!("Failed to calculate timestamp"))?;

        for fs_item in walker.filter_map(|entry| match entry {
            Ok(entry) => Some(entry),
            Err(e) => {
                warn!(
                    "Failed to read directory entry in {:?} while scrambling timestamps: {}",
                    self.target_path, e
                );
                None
            }
        }) {
            let file = File::open(fs_item.path())?;

            #[cfg(target_os = "macos")]
            {
                use std::os::macos::fs::FileTimesExt;
                file.set_times(
                    FileTimes::new()
                        .set_accessed(ts)
                        .set_modified(ts)
                        .set_created(ts),
                )?;
            }

            #[cfg(not(target_os = "macos"))]
            {
                file.set_times(FileTimes::new().set_accessed(ts).set_modified(ts))?;
            }
        }

        Ok(())
    }

    pub fn pack_as_tar(&self) -> Result<()> {
        use std::fs::File;
        use std::io::stdout;
        use tar::Builder;

        trace!("Starting tar packaging");
        let output_file: Box<dyn Write> = match &self.cleaner_config.tar {
            Some(x) if x == "-" => {
                trace!("Writing tar archive to stdout");
                Box::new(GzEncoder::new(stdout(), Compression::default()))
            }
            Some(filename) if filename.ends_with(".tar.gz") => {
                trace!("Writing tar archive to: {}", filename);
                Box::new(GzEncoder::new(
                    File::create(filename)?,
                    Compression::default(),
                ))
            }
            Some(filename) => {
                let filename = format!("{}.tar.gz", filename);
                trace!("Writing tar archive to: {}", filename);
                Box::new(GzEncoder::new(
                    File::create(filename)?,
                    Compression::default(),
                ))
            }
            None => {
                trace!("Tar packaging skipped (no tar option configured)");
                return Ok(());
            }
        };

        let mut tar = Builder::new(output_file);
        // Explicitly do not preserve timestamps and permissions
        tar.mode(tar::HeaderMode::Deterministic);
        // Append target directory
        tar.append_dir_all("", &self.target_path)?;
        trace!("Added target directory to tar archive");
        // Write termination section of archive
        tar.finish()?;

        trace!("Tar packaging completed successfully");
        Ok(())
    }

    fn latexmk_clean(&self) -> Result<()> {
        let mut cmd = Command::new("latexmk");
        cmd.args([
            "-cd",
            "-f",
            "-pdf",
            "-interaction=nonstopmode",
            "-synctex=1",
        ]);
        cmd.arg("-C");
        cmd.current_dir(self.cache_path.path());
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
        cmd.output()?;

        Ok(())
    }

    pub fn compare(&self) -> CompareResult {
        use std::process::{Command, Stdio};
        use walkdir::WalkDir;

        let compile_folder = TempDir::with_prefix("alc-ng_")?;

        let walker = WalkDir::new(self.target_path());

        for entry in walker.into_iter().filter_map(|entry| match entry {
            Ok(entry) => Some(entry),
            Err(e) => {
                warn!(
                    "Failed to read directory entry in {:?} while copying to compile folder: {}",
                    self.target_path, e
                );
                None
            }
        }) {
            use std::fs::{copy, create_dir_all};

            let stripped = entry.path().strip_prefix(&self.target_path)?;
            let target = compile_folder.path().join(stripped);

            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                create_dir_all(target)?;
            } else {
                copy(entry.path(), target)?;
            }
        }

        let main_files: Vec<_> = self.get_mains().into_iter().collect();

        // Compile each cleaned main file with a spinner
        let spinner = CompilationSpinner::new(main_files.len());
        let compile_results: Vec<_> = main_files
            .into_iter()
            .map(|main_file| {
                spinner.update(&main_file.relative().display().to_string());

                let mut cmd = Command::new(&self.latex_cmd);

                // Run in batch mode, record used files, and output PDF.
                cmd.args([
                    "-cd",
                    "-f",
                    "-pdf",
                    "-interaction=nonstopmode",
                    "-synctex=1",
                    "-recorder",
                    "-bibtex-",
                ]);

                // Append any additional LaTeX compiler arguments.
                cmd.args(&self.latex_parameters);

                // Target the main TeX file.
                cmd.arg(self.file_renames.target(main_file.relative()));

                // Execute the command in the cache directory.
                cmd.current_dir(&compile_folder);

                // Stream the output into the spinner while capturing it.
                cmd.stdout(Stdio::piped());
                cmd.stderr(Stdio::piped());

                (
                    main_file,
                    spinner
                        .run_piped(&mut cmd)
                        .is_ok_and(|o| o.status.success()),
                )
            })
            .collect();

        spinner.finish();

        // Compare the compiled results
        compile_results
            .into_iter()
            .map(|(f, success)| {
                self.warn_about_broken_renames(&f, compile_folder.path());

                if !success {
                    warn!(
                        "Failed to compile cleaned main file: {}",
                        f.relative().display()
                    );
                    return Ok((f.relative().display().to_string(), None));
                }

                let original = f.full().with_extension("pdf");
                let new_version = compile_folder
                    .path()
                    .join(self.file_renames.target(f.relative()).with_extension("pdf"));

                if !original.exists() || !new_version.exists() {
                    return Ok((f.relative().display().to_string(), None));
                }

                // Stripping metadata or resizing changes the pixels of images, so only
                // their position and size can be compared.
                let mask_images =
                    self.cleaner_config.strip_exif || self.cleaner_config.resize_images;
                let r = PixelPerfect::diff_with(&original, &new_version, mask_images)?;

                Ok((f.relative().display().to_string(), Some(r)))
            })
            .collect()
    }

    /// Warns about renamed files that the main file loaded before cleaning, but not anymore,
    /// as a reference to them was not updated. Uses the recorder files of [`Self::compare`].
    fn warn_about_broken_renames(&self, main: &SourceFile, compile_folder: &Path) {
        use crate::helper::parse_fls;

        if self.file_renames.is_empty() {
            return;
        }

        let original_fls = main.full().with_extension("fls");
        let cleaned_fls = compile_folder
            .join(self.file_renames.target(main.relative()))
            .with_extension("fls");
        let (Ok((original, _)), Ok((cleaned, _))) = (
            parse_fls(original_fls, self.cache_path.path()),
            parse_fls(cleaned_fls, compile_folder),
        ) else {
            return;
        };

        let loaded: HashSet<_> = cleaned.iter().map(|file| file.relative()).collect();
        let mut missing: Vec<_> = self
            .file_renames
            .iter()
            .filter(|(file, renamed)| {
                original.iter().any(|input| input.relative() == *file) && !loaded.contains(renamed)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        missing.sort();

        warn!(
            "{} does not load the following renamed files anymore, as references to them could not be updated:\n{}\nUpdate the references in the cleaned project, or remove the spaces from the file names in the original project and clean it again.",
            main.relative().display(),
            missing
                .iter()
                .map(|(file, renamed)| format!(" - {} (now {})", file.display(), renamed.display()))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// Executes the full cleaning pipeline.
    ///
    /// This method orchestrates cache creation, main file detection, LaTeX compilation,
    /// recorder parsing, bib reference determination, and file copying/cleaning.
    pub fn run(&mut self) -> Result<()> {
        // Build caches by copying the input files into a temporary directory,
        // unless the caller already did.
        info!("Cleaning project");
        self.scan()?;

        // Remove temporary files before trying to compile submission
        info!("Cleaning temporary files with latexmk");
        self.latexmk_clean()?;

        // Remove temporary files before trying to compile submission
        self.set_inital_file_list();

        // Detect possible main TeX files by scanning the cached directory.
        self.possible_main_files = match self.cleaner_config.user_provided_main_files.clone() {
            Some(provided) => provided
                .into_iter()
                .map(|p| SourceFile::from_path(self.cache_path.path().join(p), &self.cache_path))
                .collect::<Result<HashSet<_>, _>>()?,
            None => find_mains(self.cache_path.path())?,
        };

        // Top-level files of the 00README that do not exist cannot be compiled
        if let Some(zzrm) = &self.zzrm
            && zzrm.declares_top_level_files()
            && self.get_mains().is_empty()
        {
            bail!("The 00README declares top-level files, but none of them exists in the project");
        }

        if !std::io::stderr().is_terminal() {
            info!(
                "Found the following main TeX file(s):\n{}",
                self.possible_main_files
                    .iter()
                    .map(|f| format!(" - {}", f.relative().to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }

        // Trace the values of custom conditionals across files while compiling.
        self.prepare_if_trace();

        // Compile the identified main files using LaTeX.
        self.compile();

        self.read_if_traces();

        // Process LaTeX recorder files (.fls) to gather input and output files.
        self.process_recorder_files()?;

        // Determine BibTeX references that were not recorded by the LaTeX compiler.
        self.determine_latexmk_bib_references();

        // Replace spaces in file names of the tar archive, as arXiv would do on upload.
        self.determine_file_renames();

        // Copy only the files that were actually used into the cleaned output directory.
        info!("Copying cleaned project");
        self.copy_and_clean()?;

        // Strip the metadata before packing, so the archive contains the stripped files that
        // are also compared against the original. This has to happen before the timestamps are
        // scrambled, as exiftool sets the modification time of every file it rewrites.
        if self.cleaner_config.strip_exif {
            exif_tool::clean_inplace(
                &self.target_path,
                &self.cleaner_config.exiftool_cmd,
                &self.cleaner_config.exiftool_args,
            )?;
        } else {
            trace!("EXIF stripping skipped (not configured)");
        }

        // Scramble timestamps of newly created files
        info!("Scrambling timestamps");
        self.scramble_timestamps()?;

        // Create a tar archive if set using CONFIG
        self.pack_as_tar()?;

        Ok(())
    }

    pub fn input_path(&self) -> &Path {
        &self.input_path
    }

    pub fn target_path(&self) -> &Path {
        &self.target_path
    }

    pub fn cache_path(&self) -> &Path {
        self.cache_path.path()
    }

    pub fn stats(&self) -> &DeletionStats {
        &self.deletion_stats
    }
}

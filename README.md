# ALC-NG

![ALC-NG Logo](logo.svg)

A modern LaTeX sanitization tool for arXiv submissions. Strips unused files, comments, conditionals, and metadata while preserving the same output PDF.
Inspired by [`arxiv_latex_cleaner`](https://github.com/google-research/arxiv-latex-cleaner) from Google.

[![Paper](https://img.shields.io/badge/arXiv-2604.20927-b31b1b.svg)](https://arxiv.org/abs/2604.20927)
[![Zenodo](https://img.shields.io/badge/Zenodo-Artifact-1682d4.svg)](https://zenodo.org/record/19366799)
[![Website](https://img.shields.io/badge/Project-Website-0a7d00.svg)](https://arxiv.comsys.rwth-aachen.de)

> [!CAUTION]
> Use at your own risk. No warranty for functionality, stability, or data safety.

## Table of Contents

- [Quick Start](#quick-start)
- [Installation](#installation)
- [Usage](#usage)
- [How It Works](#how-it-works)
- [Per-File Directives](#per-file-directives)
- [Comparison with Other Tools](#comparison-with-other-tools)
- [Known Constraints & Future Work](#known-constraints--future-work)
- [Publication](#publication)
- [License](#license)

## Quick Start

```bash
# Install the prebuilt binary via Homebrew
brew install --cask comsys/tap/alc-ng

# Or build from source (requires Rust, clang, and Node.js; see Installation)
cargo install --git https://github.com/COMSYS/ALC-NG.git

# Basic cleaning (output is written to ./cleaned by default)
alc-ng ./my-latex-project

# Clean and validate that the output PDF matches the original
alc-ng ./my-latex-project -c

# Clean and create an arXiv-ready archive
alc-ng ./my-latex-project --tar submission.tar.gz
```

## Installation

### Requirements

**Build-time** (to compile `alc-ng`):
- [Rust](https://www.rust-lang.org/tools/install) (stable toolchain, incl. Cargo)
- `clang` (required by the tree-sitter build)
- [Node.js](https://nodejs.org/) (required to generate the tree-sitter grammar)

**Runtime** (to run `alc-ng`):
- A working **local TeX distribution** (e.g. TeX Live, MacTeX). ALC-NG invokes a LaTeX compiler (`latexmk` by default) to determine which files are actually used, and, when `--compare` is enabled, to recompile the cleaned output for validation.
- Optional: [`exiftool`](https://exiftool.org/) if you want to strip image metadata via `--strip-exif`.

### Prebuild binaries

Check the [GitHub releases page](https://github.com/COMSYS/ALC-NG/releases) for all artifacts (tar.gz/zip archives, `.deb`, `.rpm`, checksums, and signatures).

#### Homebrew (macOS & Linux)

```bash
brew install --cask comsys/tap/alc-ng
```

The cask in the [`COMSYS/homebrew-tap`](https://github.com/COMSYS/homebrew-tap) tap is updated automatically for every tagged release and installs the prebuilt binary into `$(brew --prefix)/bin`.

> [!NOTE]
> The macOS binaries are codesigned (Developer ID Application certificate) and notarized automatically as part of the release pipeline, so Gatekeeper accepts them out of the box.
> All other published binaries are currently **unsigned**. Code signing for Windows is in progress.
> Cautious users should [build from source](#from-source-cargo) instead.

### Verifying release artifacts

Every release ships a checksum file (`alc-ng_<version>_checksums.txt`) plus a [Sigstore](https://www.sigstore.dev/) keyless signature bundle (`.sigstore.json`) for each artifact. Verification requires no keys or configuration:

```console
# Check the SHA256 checksum of every downloaded artifact
$ sha256sum -c alc-ng_<version>_checksums.txt --ignore-missing

# Verify a Sigstore signature against the public Fulcio certificate transparency log
$ cosign verify-blob \
    --bundle alc-ng_<version>_<platform>.tar.gz.sigstore.json \
    --certificate-identity-regexp='^https://github\.com/COMSYS/ALC-NG/\.github/workflows/' \
    --certificate-oidc-issuer=https://token.actions.githubusercontent.com \
    alc-ng_<version>_<platform>.tar.gz
```

Install `cosign` via `brew install cosign`, or see the [cosign releases page](https://github.com/sigstore/cosign/releases).

### From Source (Cargo)

```bash
cargo install --git https://github.com/COMSYS/ALC-NG.git
```

> [!WARNING]
> The build also compiles the tree-sitter grammar and can therefore take a few minutes. This is expected.

## Usage

```bash
alc-ng [OPTIONS] <INPUT_PATH> [<OUTPUT_PATH>]
```

`<INPUT_PATH>` points to your LaTeX project directory. Cleaned files are written to `<OUTPUT_PATH>` (default `./cleaned`).

### Common Examples

```bash
# Clean and validate the output PDF against the original
alc-ng ./my-latex-project -c

# Clean with verbose debug logging
alc-ng ./my-latex-project -v

# Strip image metadata and downscale images
alc-ng ./my-latex-project --strip-exif --resize-images --target-dpi 300

# Produce a ready-to-upload arXiv archive
alc-ng ./my-latex-project --tar submission.tar.gz

# Force continuation on errors, keep .bib files, also clean .sty/.cls
alc-ng ./my-latex-project --keep-bib --clean-classes --latex-cmd pdflatex -f
```

### Command-Line Options

| Option | Short | Default | Description |
|---|---|---|---|
| `<INPUT_PATH>` | | *(required)* | LaTeX project directory to clean |
| `<OUTPUT_PATH>` | | `./cleaned` | Destination directory for cleaned files |
| `--compare` | `-c` | `false` | Recompile the cleaned project and pixel-compare PDFs against the original. This will produce image diffs of pages that are not identical. |
| `--verbose` | `-v` | `false` | Enable debug logging |
| `--force` | `-f` | `false` | Continue on recoverable errors |
| `--main-files` | `-m` | | Manually provide a list of main tex files as compile entrypoints.<br>The cleaner can usually infer main tex files automatically. |
| `--keep-bib` | | `false` | Keep `.bib`, `.bst`, `.bbx`, `.dbx`, and `.cbx` files (by default only the generated `.bbl` is kept) |
| `--clean-classes` | | `false` | Also clean `.sty` and `.cls` files |
| `--latex-cmd` | | `latexmk` | LaTeX compiler to invoke (e.g. `latexmk`, `pdflatex`) |
| `--latex-args` | | | Extra arguments passed to the LaTeX compiler |
| `--exiftool-cmd` | | `exiftool` | exiftool binary to use |
| `--exiftool-args` | | | Extra arguments passed to exiftool |
| `--strip-exif` | | `false` | Strip metadata from images. Not reliable for PDF files (see [Limits of `--strip-exif`](#limits-of---strip-exif)) |
| `--resize-images` | | `false` | Downscale PNG and JPEG images to the resolution they are rendered at in the PDF, as far as possible without changing the layout (see [Resizing Images](#resizing-images)) |
| `--target-dpi` | | `300` | Resolution (pixels per inch, as rendered) that resized images keep at least |
| `--no-zzrm` | | `false` | Ignore an existing `00readme` file |
| `--no-ignore` | | `false` | Scan every file and directory. By default, files that git would ignore (`.gitignore` rules) and hidden files such as `.git` are skipped, ripgrep-style |
| `--tar` | | | Write a `.tar.gz` archive (use `-` to pipe to stdout). In an interactive terminal, suggests enabling `--rename-files` if any file name contains spaces |
| `--rename-files` | | `false` | Replace spaces in file names with underscores (as arXiv does on upload) and update references to the renamed files |
| `--skip-watermark` | | `false` | Do not add a watermark to cleaned files |
| `--diff-color` | | `ff0000` | Provide a color for pixel that have changed during the pixel-perfect compare. |

## How It Works

ALC-NG combines several techniques to sanitize LaTeX projects while preserving the compiled output:

- **Reliable unused-content analysis.** Compiles the project with a local LaTeX installation to determine which files are actually used, then parses each LaTeX file with [Tree-Sitter](https://tree-sitter.github.io/tree-sitter/) to strip unused parts. Tested on all 2.8M arXiv papers with an 85% success rate (as of December 2025, `alc-ng` 0.1.0).
- **Ripgrep-style scanning.** The scan skips files and directories that git would ignore (`.gitignore`, `.git/info/exclude`, the global ignore file) as well as hidden files such as `.git`; pass `--no-ignore` to restore the full walk.
- **Sensitive metadata removal.** Optionally uses exiftool to strip metadata from images (with [limits](#limits-of---strip-exif), especially for PDF files).
- **Size optimization.** Downscales images to the resolution they are rendered at, without changing the layout; by default keeps only the generated `.bbl` instead of all `.bib` files.
- **Validation.** Performs a pixel-perfect comparison between the original and cleaned PDFs to confirm correctness.
- **arXiv-ready packaging.** Cleaned projects can be emitted directly as `.tar.gz` archives.

### Resizing Images

With `--resize-images`, every PNG and JPEG is reduced to the resolution of its largest placement in the compiled PDF, but not below `--target-dpi` (300 by default). A thumbnail is reduced much further than a full-width figure. Images are never enlarged.

When comparing the PDFs, resized images are compared by the average color of small blocks. With a `--target-dpi` well below 150, images with sharp details such as thin lines can therefore be reported as different, even though the layout is unchanged.

TeX derives the natural size of an image from its pixel count and resolution, and every size it computes for the image depends on it, even with an explicit `width` (graphicx scales in fixed-point arithmetic). A resized image therefore keeps its natural size exactly: pixels and resolution are scaled by the same factor. pdfTeX reads resolutions in whole dpi, so only multiples of 1/gcd(width, height, dpi) are possible; if none reaches the target, the image is left unchanged.

Everything else that affects rendering is kept: ICC profiles and PNG color chunks are copied, transparent images are resampled with premultiplied alpha, and CMYK JPEGs are left unchanged. Images are never rotated according to their EXIF orientation, as no TeX engine applies it. A resized file that would not be smaller is not used. XeTeX reads PNG resolutions more precisely than pdfTeX, so the natural size of a resized PNG can differ there by a fraction of a point.

## Per-File Directives

You can disable specific cleaning steps for an individual file by adding a special comment to it. A directive is a normal LaTeX comment that starts with the `!ALC-NG` tag:

```latex
% !ALC-NG <directive> [<directive> …]
```

Several directives can be listed on one line (space‑separated) and across multiple lines. The directive may appear on **any** comment line in the file — it does not have to be the first comment. The tag and the directives are case‑insensitive, e.g. `% !alc-ng Keep-Comments` works as well. Directive‑looking text inside `verbatim` or `lstlisting` environments is ignored, and so are directives after `\end{document}`, since that content is removed, unless the file keeps it with `keep-tail` or `keep-all`.

| Directive | Effect |
|---|---|
| `keep-comments` | Keep all comments: line and inline comments, the `comment` environment, `\usepackage{comment}`, and custom comment commands (empty‑body `\newcommand`) together with their invocations. |
| `keep-ifs` | Keep conditional (`\if…`) blocks unevaluated, preserving both branches. *Alias: `keep-conditionals`.* |
| `keep-tail` | Keep content that appears after `\end{document}`. *Alias: `keep-oob`.* |
| `keep-all` | Do not clean the file at all; copy it byte‑for‑byte. *Aliases: `skip`, `noclean`.* |

Unknown directives are reported and ignored. The directive line itself is always kept in the output, except after `\end{document}` without `keep-tail` or `keep-all`.

> [!NOTE]
> Directives only apply to tex files (`.tex`, `.sty`, `.cls`, …). They cannot be placed in binary files such as images.

Example — keep the comments in a single file while everything else is cleaned normally:

```latex
% My paper
% !ALC-NG keep-comments
\documentclass{article}
\begin{document}
Hello World! % this comment survives
\end{document}
```

## Comparison with Other Tools

*Sorted by technology and endorsement by arXiv. None of these tools reliably sanitizes all test cases, but a subset of authors nonetheless apply them prior to submission.*

| Name | Claimed Features | T1 | T2 | T3 | T4 | T5 | T6 | T7 | T8 | T9 |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **[perl one-liner](https://info.arxiv.org/help/faq/whytex.html)** | comments | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |
| **[arxiv_latex_cleaner](https://github.com/google-research/arxiv-latex-cleaner)** | dangling files<br>comments | ✅ | ❌ | ✅ | ❌ | ✅ | ✅ | ❌ | 🛠️ | ✅ |
| **[latexindent.pl](https://github.com/cmhughes/latexindent.pl)** | comments | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |
| **[arXiv Cleaner](https://github.com/elsa-lab/arxiv-cleaner)** | dangling files<br>comments | ✅ | ✅ | 💥 | ❌ | ✅ | ❌ | ❌ | ❌ | ✅ |
| **[Sub. Sanitizer & Flattener](https://github.com/davidstutz/arxiv-submission-sanitizer-flattener)** | dangling files | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |
| **[pandoc](https://pandoc.org/)** | n/a | ✅ | ✅ | ✅ | ✅ | ✅ | ❌ | ✅ | ✅ | ❌ |
| **ALC-NG** *(this project)* | dangling files<br>metadata<br>comments | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |

**Comment cleanup tests (T1 to T9):**
1. Inline comment removal
2. `\%` detection
3. `comment` environment
4. Retain comments within special environments
5. Out-of-document removal
6. `\iffalse` / `\if0` handling
7. Custom `\if` removal
8. No-argument command cleaning
9. `.bbl` file support

**Symbol key:** ✅ cleans successfully. ❌ unsuccessful. 🛠️ manual action required. 💥 tool crashes.

## Known Constraints & Future Work

### Bib file cleaning

We currently do not support stripping unused entries from bibliographies. The default action is to only preserve the `.bbl` file that suffices to compile the document. You can use the `--keep-bib` flag to also preserve the original `.bib`, `.bst`, `.bbx`, `.dbx`, and `.cbx`, file when cleaning.

We are planning to add support for this [later](#possible-enhancements).

### Supported comment types

We try to remove as much (unneeded) information as possible. We also evaluate ifs and consider custom command comments (command definitions with empty body). Below you can see examples of how the cleaner handles different cases.

> [!TIP]
> To preserve comments, conditionals, or trailing content in a specific file, opt out per file using a [`% !ALC-NG …` directive](#per-file-directives).

> [!NOTE]
> Magic comments that editors and build tools read are kept: `% !TEX …` (e.g. `% !TEX root = main.tex`, `% !TEX program = xelatex`), `% !BIB …`, and the cleaner's own [`% !ALC-NG …` directives](#per-file-directives). The tag must directly follow the `%` and is case‑insensitive (`%!TeX` works as well).

> [!NOTE]
> We cannot replicate every custom control flow logic. If you use custom control flows, make sure that the cleaner has picked it up or that you evaluate it before passing the source code to the cleaner.

```latex
\documentclass[12pt]{article}
\usepackage{comment}
\usepackage{listings}

\newcommand{\customcmd}[1]{custom:~#1}
\renewcommand{\customcmd}[1]{} % ignore the argument (8)

\newif\iffoo
\foofalse % set iffoo to false

% (5) out of document removal: Should be gone

\begin{document}
% (1) inline comment removal (1/2): Should be gone
Hello World! \cite{latex2e}% (1) inline comment removal (2/2): Part after percent should be gone

% comment after % Should be gone
20\textbackslash\% just a percent: Should remain
new line \\%still a comment (2) doublebackslash percent detection: Should be gone

\begin{comment}
comment without percent (3) comment env.: Should be gone
\end{comment}

\begin{verbatim}
\% not a comment (4) special env.: Should remain
\end{verbatim}

\begin{lstlisting}
int a = 2 \% 1 \# ---"--- (4) special env.: Should remain
\end{lstlisting}

% (6) iffalse removal test cases
\iffalse a. should be gone \fi
\if0 -. should be gone \fi
\iftrue 1. should remain \fi
\iffalse b. should be gone
\else 2. should remain \fi
\if0 -. should be gone
\else +. should remain \fi
\iftrue 3. should remain
\else c. should be gone \fi

% (7) custom if clause removal test cases
\iffoo should be gone too \fi
\iffoo should be gone too
\else should remain too \fi

% the next line requires (8) no argument command cleaning
\customcmd{just a comment: Should be gone}

\bibliographystyle{plain} % Relevant for (9)
\bibliography{example} % Relevant for (9)

\end{document}
(5) out of document removal: Should be gone
```

### No metadata cleaning with default settings

Due to the way that removing metadata can affect the rendering of images (e.g. color), it is disabled by default. With `--strip-exif`, the metadata is stripped without touching the pixels: the EXIF orientation tag is simply removed, which does not change the rendering, since no TeX engine applies it. Please verify manually that the resulting PDF file still looks acceptable to you. Removing metadata is an important part to remove privacy and security sensitive information.

### Limits of `--strip-exif`

Not all metadata is removed from every format. Please check these files yourself before publishing them:

- **PDF:** exiftool only hides the metadata (e.g. author and title), so it can be recovered from the file. The metadata of images embedded in the PDF, which can include GPS coordinates, is not removed at all. ALC-NG prints a warning that lists the affected files.
- **EPS:** the comments `%%Creator`, `%%Title`, `%%For` and `%%CreationDate` are blanked, but other text in the file is kept, e.g. program-specific comments.
- Formats that exiftool cannot write, such as SVG and BMP, are not changed.

If exiftool reports an error for a file, ALC-NG prints it and continues, so that file may still contain metadata.

### No cleaning of class and style files

We currently only clean `.tex` files by default. You can turn on cleaning of other latex-like files (like `.sty` and `.cls`) with the `--clean-classes` flag.
We found class files regularly not containing sensitive information, but carrying complex latex code causing grammar parsing errors.
Depending on the result error, the cleaned file can be broken. This is for example the case for the IEEE class file.
As grammar errors stop the cleaner unless `--force` is set (see below), cleaning such class files requires `--force` or a `% !ALC-NG keep-all` directive in the file.

### Grammar errors stop the cleaner

Content that the LaTeX grammar cannot parse is copied without cleaning, including its comments and conditionals.
A single mistake, such as a missing `\fi` or an unclosed environment, can make the whole document body unparsable, even though LaTeX still compiles the document.
Thus, the cleaner reports all grammar errors of a file and stops unless `--force` is set:

```text
Error: Found 1 grammar error(s) in main.tex. Content that cannot be parsed is copied without cleaning, including its comments and conditionals:
  - main.tex:10:0: missing `\fi` to close "\\ifdraft..." at 4:0
```

Fix the LaTeX source, keep the file as is with a `% !ALC-NG keep-all` [directive](#per-file-directives), or continue with `--force` and check the cleaned file manually.
Errors in the content after `\end{document}`, which is removed, are ignored.
If your LaTeX is valid, please open an issue so we can improve the grammar.

### Supported new-command definitions

<details>
<summary>Click to expand the full list</summary>

```latex
\newcommand                         \DeclareRobustCommand
\newcommand*                        \DeclareRobustCommand*
\renewcommand                       \DeclareMathOperator
\renewcommand*                      \DeclareMathOperator*
\providecommand                     \NewDocumentCommand
\providecommand*                    \RenewDocumentCommand
\ProvideDocumentCommand             \DeclareDocumentCommand
\NewExpandableDocumentCommand       \RenewExpandableDocumentCommand
\ProvideExpandableDocumentCommand   \DeclareExpandableDocumentCommand
\NewCommandCopy                     \RenewCommandCopy
\DeclareCommandCopy                 \def
\gdef                               \edef
\xdef
```

See the [tree-sitter grammar file](https://github.com/COMSYS/ALC-NG/blob/094e8ff48b58ee156022e2cb7fde0314761d846f/external/ts-latex/grammar.js#L1110) for the full list.

</details>

### Possible enhancements

The following items are known limitations we would like to address in future versions:

- **Citation-key and label anonymization.** Replace user-chosen `\cite{...}` keys and `\label{...}` identifiers with neutral placeholders.
- **Deeper `.bib` cleanup.** Keep only entries actually referenced by the document, and optionally strip unused custom fields.
- **Directory flattening.** Collapse the project's directory structure and reduce the number of TeX files to the necessary minimum.
- **Unused packages.** Detect and remove `\usepackage{...}` lines whose macros are never used.
- **Unused imports.** Drop `\input{}` / `\include{}` references to files that do not contribute to the final document.
- **Default `00README` generation.** Auto-generate a sensible default `00README` when none is present.

## Publication

If you use any portion of this work, please cite our paper:

> Jan Pennekamp, Johannes Lohmöller, David Schütte, Joscha Loos, Martin Henze.
> **Hidden Secrets in the arXiv. Discovering, Analyzing, and Preventing Unintentional Information Disclosure in Source Files of Scientific Preprints.**
> In *Proceedings of 2026 IEEE Symposium on Security and Privacy (SP '26)*, San Francisco, CA, May 18-21, 2026.

```bibtex
@inproceedings{pennekamp2026arxiv,
  author    = {Pennekamp, Jan and Lohm{\"o}ller, Johannes and Sch{\"u}tte, David and Loos, Joscha and Henze, Martin},
  title     = {Hidden Secrets in the arXiv. Discovering, Analyzing, and Preventing Unintentional Information Disclosure in Source Files of Scientific Preprints},
  booktitle = {Proceedings of the 2026 IEEE Symposium on Security and Privacy (SP '26)},
  year      = {2026},
  month     = {05},
  publisher = {IEEE},
  doi       = {10.1109/SP63933.2026.00217}
}
```

Related resources:

- [![arXiv](https://img.shields.io/badge/arXiv-2604.20927-b31b1b.svg)](https://arxiv.org/abs/2604.20927) Paper preprint
- [![Zenodo](https://img.shields.io/badge/Zenodo-Artifact-1682d4.svg)](https://zenodo.org/record/19366799) Reproducibility artifact
- [![Website](https://img.shields.io/badge/Project-Website-0a7d00.svg)](https://arxiv.comsys.rwth-aachen.de) Project website

## License

ALC-NG is released under the MIT License. See [LICENSE](LICENSE) for the full text.

Copyright © 2026 COMSYS, RWTH Aachen University, and the authors.

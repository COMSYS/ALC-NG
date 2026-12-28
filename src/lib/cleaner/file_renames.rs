use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};

use log::warn;
use tree_sitter::Node;

use crate::cleaner::file_references::{ReferencingFile, rewrite_references};

/// Renames of project files whose path contains spaces.
///
/// arXiv replaces spaces in file names with underscores, which breaks `\input`,
/// `\includegraphics` and similar references to those files. Renaming the files
/// up front and rewriting the references keeps the submission compilable.
#[derive(Debug, Default, Clone)]
pub struct FileRenames {
    /// Maps the original relative path to the new relative path.
    renames: HashMap<PathBuf, PathBuf>,
}

impl FileRenames {
    /// Computes the renames for the given relative paths of all project files.
    ///
    /// A file is not renamed if its new name would collide with another file.
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Self {
        let paths: HashSet<&Path> = paths.into_iter().collect();
        let mut renames = HashMap::new();
        let mut kept: Vec<PathBuf> = Vec::new();
        let mut taken: HashSet<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();

        let mut candidates: Vec<&Path> = paths
            .iter()
            .copied()
            .filter(|p| contains_space(p))
            .collect();
        // Sort for deterministic collision handling
        candidates.sort();

        for path in candidates {
            let Some(new_path) = replace_spaces(path) else {
                warn!("Not renaming {}: path is not valid UTF-8", path.display());
                kept.push(path.to_path_buf());
                continue;
            };

            if taken.contains(&new_path) {
                warn!(
                    "Not renaming {} to {}: a file with that name already exists",
                    path.display(),
                    new_path.display()
                );
                kept.push(path.to_path_buf());
                continue;
            }

            taken.insert(new_path.clone());
            renames.insert(path.to_path_buf(), new_path);
        }

        // A directory is renamed as a whole: references to it (e.g. `\graphicspath`) lead to
        // all of its files, so if one of them keeps its name, the others must keep theirs as well.
        loop {
            let blocked: Vec<PathBuf> = renames
                .keys()
                .filter(|path| {
                    path.ancestors()
                        .skip(1)
                        .filter(|dir| contains_space(dir))
                        .any(|dir| kept.iter().any(|k| k.starts_with(dir)))
                })
                .cloned()
                .collect();

            if blocked.is_empty() {
                break;
            }

            for path in blocked {
                warn!(
                    "Not renaming {}: other files in its directory cannot be renamed",
                    path.display()
                );
                renames.remove(&path);
                kept.push(path);
            }
        }

        Self { renames }
    }

    /// Returns `true` if no file is renamed.
    pub fn is_empty(&self) -> bool {
        self.renames.is_empty()
    }

    /// Iterates over all renames as `(original, new)` relative paths.
    pub fn iter(&self) -> impl Iterator<Item = (&PathBuf, &PathBuf)> {
        self.renames.iter()
    }

    /// Returns the relative path a file is written to in the cleaned project.
    pub fn target(&self, relative: &Path) -> PathBuf {
        self.renames
            .get(relative)
            .cloned()
            .unwrap_or_else(|| relative.to_path_buf())
    }

    /// Returns `true` if a file reference refers to a renamed file or directory by a name
    /// that contains spaces. Unknown parts of the reference (`None`) match anything.
    ///
    /// References may omit the file extension and may be relative to a directory
    /// set elsewhere (e.g. `\graphicspath` or `\import`) or to the including file
    /// (e.g. `../figs/plot` in a subfile), so a reference matches if, without leading
    /// `./` and `../`, it is a trailing part of a renamed path, with or without extension.
    pub fn is_referenced_by(&self, reference: &[Option<u8>]) -> bool {
        let mut pattern = reference;
        loop {
            pattern = match pattern {
                [Some(b'.'), Some(b'/'), rest @ ..] => rest,
                [Some(b'.'), Some(b'.'), Some(b'/'), rest @ ..] => rest,
                _ => break,
            };
        }
        while let [rest @ .., Some(b'/')] = pattern {
            pattern = rest;
        }

        if !pattern.contains(&Some(b' ')) {
            return false;
        }

        self.renames.keys().any(|original| {
            // The file itself, the file without extension and all parent directories
            let without_extension = original.with_extension("");
            std::iter::once(original.as_path())
                .chain(std::iter::once(without_extension.as_path()))
                .chain(original.ancestors().skip(1))
                .filter_map(to_slash_string)
                .any(|candidate| {
                    let candidate = candidate.as_bytes();
                    std::iter::once(0)
                        .chain((1..candidate.len()).filter(|&start| candidate[start - 1] == b'/'))
                        .any(|start| matches(pattern, &candidate[start..]))
                })
        })
    }

    /// Rewrites all references to renamed files in a single LaTeX source and leaves
    /// everything else untouched. Returns `None` if nothing was rewritten.
    ///
    /// Commands defined in other files are unknown, see [`rewrite_references`] to
    /// rewrite all files of a submission.
    pub fn rewrite_references(
        &self,
        content: &[u8],
        root: Node,
        filename: &str,
    ) -> Option<Vec<u8>> {
        let file = ReferencingFile {
            content,
            root,
            filename,
        };
        rewrite_references(&[file], self).pop().flatten()
    }
}

/// Returns `true` if the pattern matches the whole text. `None` matches any text.
fn matches(pattern: &[Option<u8>], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // The last `None` and the position in the text up to which it matches
    let mut backtrack = None;

    while t < text.len() {
        match pattern.get(p) {
            Some(Some(byte)) if *byte == text[t] => {
                p += 1;
                t += 1;
            }
            Some(None) => {
                backtrack = Some((p, t));
                p += 1;
            }
            _ => {
                let Some((unknown, matched)) = backtrack else {
                    return false;
                };
                backtrack = Some((unknown, matched + 1));
                p = unknown + 1;
                t = matched + 1;
            }
        }
    }

    pattern[p..].iter().all(Option::is_none)
}

fn contains_space(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().contains(&b' ')
}

fn replace_spaces(path: &Path) -> Option<PathBuf> {
    path.components()
        .map(|component| match component {
            Component::Normal(name) => name.to_str().map(|n| PathBuf::from(n.replace(' ', "_"))),
            other => Some(PathBuf::from(other.as_os_str())),
        })
        .collect()
}

/// Joins the components with `/`, the separator used in LaTeX sources.
fn to_slash_string(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_str()),
            _ => None,
        })
        .collect();
    let joined = parts?.join("/");

    (!joined.is_empty()).then_some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsing::parse;

    /// Rewrites the argument of an `\input`, `None` if it is not rewritten.
    fn rewrite_reference(renames: &FileRenames, reference: &str) -> Option<String> {
        let content = format!("\\input{{{reference}}}");
        let tree = parse(content.as_bytes()).unwrap();
        let rewritten =
            renames.rewrite_references(content.as_bytes(), tree.root_node(), "test.tex")?;
        let rewritten = String::from_utf8(rewritten).unwrap();

        Some(rewritten["\\input{".len()..rewritten.len() - 1].to_string())
    }

    fn renames(paths: &[&str]) -> FileRenames {
        FileRenames::new(paths.iter().map(Path::new))
    }

    #[test]
    fn renames_files_with_spaces() {
        let r = renames(&["main.tex", "my figure.png", "sub dir/a b.tex"]);

        assert_eq!(r.target(Path::new("main.tex")), Path::new("main.tex"));
        assert_eq!(
            r.target(Path::new("my figure.png")),
            Path::new("my_figure.png")
        );
        assert_eq!(
            r.target(Path::new("sub dir/a b.tex")),
            Path::new("sub_dir/a_b.tex")
        );
    }

    #[test]
    fn skips_collisions() {
        let r = renames(&["a b.tex", "a_b.tex"]);

        assert!(r.is_empty());
        assert_eq!(r.target(Path::new("a b.tex")), Path::new("a b.tex"));
    }

    #[test]
    fn rewrites_references() {
        let r = renames(&["main.tex", "figures/my figure.png", "my dir/sec 1.tex"]);

        let rewrite = |s: &str| rewrite_reference(&r, s);

        assert_eq!(
            rewrite("figures/my figure.png").as_deref(),
            Some("figures/my_figure.png")
        );
        assert_eq!(
            rewrite("figures/my figure").as_deref(),
            Some("figures/my_figure")
        );
        assert_eq!(
            rewrite("./figures/my figure").as_deref(),
            Some("./figures/my_figure")
        );
        // Relative to \graphicspath
        assert_eq!(rewrite("my figure").as_deref(), Some("my_figure"));
        // Directory, e.g. in \import
        assert_eq!(rewrite("my dir/").as_deref(), Some("my_dir/"));
        assert_eq!(rewrite("my dir/sec 1").as_deref(), Some("my_dir/sec_1"));
        // Relative to the including file, e.g. in a subfile
        assert_eq!(
            rewrite("../figures/my figure").as_deref(),
            Some("../figures/my_figure")
        );
        assert_eq!(
            rewrite("./../my dir/sec 1").as_deref(),
            Some("./../my_dir/sec_1")
        );
        // Surrounding whitespace is kept
        assert_eq!(rewrite(" my figure ").as_deref(), Some(" my_figure "));

        assert_eq!(rewrite("main"), None);
        assert_eq!(rewrite("other file"), None);
        assert_eq!(rewrite("figure"), None);
    }

    #[test]
    fn rewrites_references_in_source() {
        let r = renames(&["main.tex", "part one.tex"]);
        let content = b"% !ALC-NG keep-all\n\\input{part one} % keep me\n\\input{other file}\n";
        let tree = parse(content).unwrap();

        let rewritten = r.rewrite_references(content, tree.root_node(), "test.tex");

        assert_eq!(
            rewritten.as_deref(),
            Some(&b"% !ALC-NG keep-all\n\\input{part_one} % keep me\n\\input{other file}\n"[..])
        );
        assert_eq!(
            renames(&["a b.tex"]).rewrite_references(
                b"no refs",
                parse(b"no refs").unwrap().root_node(),
                "t"
            ),
            None
        );
    }

    #[test]
    fn rewrites_references_of_search_paths_and_package_commands() {
        let r = renames(&[
            "my figs/plot.png",
            "my refs.bib",
            "my doc.pdf",
            "code/my script.py",
            "figs/my diagram.tex",
        ]);
        let content = br"\graphicspath{{figs/}{my figs/}}
\addbibresource{my refs.bib}
\includepdf[pages=-]{my doc}
\lstinputlisting[language=Python]{code/my script.py}
\includestandalone[width=\linewidth]{figs/my diagram}
";
        let tree = parse(content).unwrap();

        let rewritten = r.rewrite_references(content, tree.root_node(), "test.tex");

        assert_eq!(
            rewritten.as_deref(),
            Some(
                &br"\graphicspath{{figs/}{my_figs/}}
\addbibresource{my_refs.bib}
\includepdf[pages=-]{my_doc}
\lstinputlisting[language=Python]{code/my_script.py}
\includestandalone[width=\linewidth]{figs/my_diagram}
"[..]
            )
        );
    }

    /// A rewritten directory reference (e.g. in `\graphicspath` or `\import`) must lead to
    /// the new location of every file in it, also if only some of them can be renamed.
    #[test]
    fn directory_references_match_renamed_files() {
        // `my dir/x.png` keeps its name, as `my_dir/x.png` exists
        let r = renames(&["my dir/x.png", "my dir/y.png", "my_dir/x.png"]);
        let directory = rewrite_reference(&r, "my dir/").unwrap_or_else(|| "my dir/".to_string());

        for file in ["x.png", "y.png"] {
            assert_eq!(
                Path::new(&format!("{directory}{file}")),
                r.target(Path::new(&format!("my dir/{file}"))),
                "{file}"
            );
        }
    }
}

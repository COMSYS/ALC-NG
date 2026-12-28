//! Rewriting of references to renamed files, see [`FileRenames`].
//!
//! A file name is not always written where the file is loaded:
//!
//! ```latex
//! \newcommand{\figdir}{my figs}
//! \newcommand{\fig}[1]{\includegraphics{\figdir/#1}}
//! \fig{my plot}
//! ```
//!
//! Thus, references are resolved across all files of the submission. Commands without
//! parameters are replaced by their body and parameters by the arguments of the invocations.
//! Each resolved byte remembers where it was written, so if the result refers to a renamed
//! file, the spaces are replaced at their origin. Text that does not end up in a file name is
//! never changed. What cannot be resolved (e.g. commands of packages) matches anything.
//!
//! Spaces are replaced by underscores one by one, so all positions in the files stay valid.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use log::{info, warn};
use tree_sitter::Node;

use crate::cleaner::file_renames::FileRenames;

/// Upper bound for nested commands, which also stops recursive definitions.
const MAX_DEPTH: usize = 8;

/// Upper bound for the number of definitions considered of a command that is redefined.
const MAX_DEFINITIONS: usize = 16;

/// Commands that load a file: the name, the number of mandatory arguments and the index of
/// the argument with the file name. Commands known to the grammar are listed as well, as they
/// may be the target of a `\let`.
const FILE_COMMANDS: [(&[u8], usize, usize); 18] = [
    (br"\includegraphics", 1, 0),
    (br"\includegraphics*", 1, 0),
    (br"\adjincludegraphics", 1, 0),
    (br"\adjincludegraphics*", 1, 0),
    (br"\adjustimage", 2, 1),
    (br"\adjustimage*", 2, 1),
    (br"\includesvg", 1, 0),
    (br"\includeinkscape", 1, 0),
    (br"\includepdf", 1, 0),
    (br"\includestandalone", 1, 0),
    (br"\lstinputlisting", 1, 0),
    (br"\verbatiminput", 1, 0),
    (br"\VerbatimInput", 1, 0),
    (br"\input", 1, 0),
    (br"\include", 1, 0),
    (br"\subfile", 1, 0),
    (br"\subfileinclude", 1, 0),
    (br"\bibliographystyle", 1, 0),
];

/// Environments whose first mandatory argument is a file name.
const FILE_ENVIRONMENTS: [&[u8]; 2] = [b"overpic", b"overpic*"];

/// A parsed file whose references are resolved.
pub struct ReferencingFile<'a> {
    pub content: &'a [u8],
    pub root: Node<'a>,
    /// Name of the file, used for logging.
    pub filename: &'a str,
}

/// Rewrites the references to renamed files in all files of a submission.
///
/// Returns the new content of each file, or `None` if it does not change. The new content has
/// the same length and the same lines as the original.
pub fn rewrite_references(
    files: &[ReferencingFile],
    renames: &FileRenames,
) -> Vec<Option<Vec<u8>>> {
    if renames.is_empty() {
        return files.iter().map(|_| None).collect();
    }

    let mut resolver = Resolver {
        files,
        renames,
        definitions: HashMap::new(),
        variant: 0,
        edits: vec![BTreeSet::new(); files.len()],
        ambiguous: BTreeSet::new(),
    };

    let mut sites = Vec::new();
    for (index, file) in files.iter().enumerate() {
        resolver.collect(index, file.root, &mut sites);
    }

    // It is unknown which definition of a redefined command an invocation uses
    let variants = resolver
        .definitions
        .values()
        .map(Vec::len)
        .max()
        .unwrap_or(1)
        .min(MAX_DEFINITIONS);
    for variant in 0..variants {
        resolver.variant = variant;
        for site in &sites {
            resolver.resolve_site(site, &[], MAX_DEPTH);
        }
    }

    for name in &resolver.ambiguous {
        warn!(
            "An argument of {} is the name of a renamed file, but {} also uses it for something else (e.g. a caption or label). Check the invocations in the cleaned project.",
            String::from_utf8_lossy(name),
            String::from_utf8_lossy(name),
        );
    }

    files
        .iter()
        .zip(&resolver.edits)
        .map(|(file, edits)| {
            if edits.is_empty() {
                return None;
            }

            info!("Updating references to renamed files in {}", file.filename);
            let mut content = file.content.to_vec();
            for &position in edits {
                content[position] = b'_';
            }
            Some(content)
        })
        .collect()
}

/// A byte of a resolved reference.
#[derive(Clone, Copy)]
enum Symbol {
    /// A byte and where it was written (file and position).
    Byte(u8, usize, usize),
    /// Text that is not known.
    Unknown,
}

/// A place where a file name may be used.
#[derive(Clone)]
enum Site {
    /// A file name recognized by the grammar.
    Path(usize, Range<usize>),
    /// An invocation of the named command, whose arguments start at the given position.
    Invocation(usize, Vec<u8>, usize),
    /// The begin of an environment in [`FILE_ENVIRONMENTS`], whose arguments start at the
    /// given position.
    Environment(usize, usize),
}

/// A parameter of a command.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parameter {
    Mandatory,
    Optional,
    Star,
}

/// The definition of a command in the submission.
struct Definition {
    file: usize,
    /// The parameters, `None` if they are not supported (e.g. delimited parameters of `\def`).
    parameters: Option<Vec<Parameter>>,
    /// Default value of the first parameter.
    default: Option<Range<usize>>,
    /// The body without its braces.
    body: Range<usize>,
    /// The places in the body where a file name may be used.
    sites: Vec<Site>,
    /// The command that this command is a copy of, e.g. due to `\let`.
    alias: Option<Vec<u8>>,
}

struct Resolver<'a> {
    files: &'a [ReferencingFile<'a>],
    renames: &'a FileRenames,
    definitions: HashMap<Vec<u8>, Vec<Definition>>,
    /// Index of the definition used for redefined commands.
    variant: usize,
    /// Positions of the spaces to replace in each file.
    edits: Vec<BTreeSet<usize>>,
    /// Commands with a rewritten argument that they also use for something else.
    ambiguous: BTreeSet<Vec<u8>>,
}

impl<'a> Resolver<'a> {
    /// Collects the definitions of the subtree and all places that may use a file name.
    fn collect(&mut self, file: usize, node: Node, sites: &mut Vec<Site>) {
        let content = self.files[file].content;

        match node.kind() {
            "path" | "quoted_path" | "glob_pattern" => {
                sites.push(Site::Path(file, node.byte_range()));
                return;
            }
            "new_command_definition" | "old_command_definition" | "let_command_definition" => {
                self.collect_definition(file, node, sites);
                return;
            }
            "command_name" => sites.push(Site::Invocation(
                file,
                content[node.byte_range()].to_vec(),
                node.end_byte(),
            )),
            "begin" => {
                if let Some(name) = node.child_by_field_name("name")
                    && FILE_ENVIRONMENTS.contains(&inner(content, name.byte_range()).1)
                {
                    sites.push(Site::Environment(file, name.end_byte()));
                }
            }
            _ => (),
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.collect(file, child, sites);
        }
    }

    fn collect_definition(&mut self, file: usize, node: Node, sites: &mut Vec<Site>) {
        let content = self.files[file].content;
        let (Some(declaration), Some(implementation)) = (
            node.child_by_field_name("declaration"),
            node.child_by_field_name("implementation"),
        ) else {
            return;
        };
        let name = inner(content, declaration.byte_range()).1.to_vec();
        let (body, body_text) = inner(content, implementation.byte_range());

        // `\let` and `\NewCommandCopy`
        if implementation.kind() != "curly_group_impl" {
            self.definitions.entry(name).or_default().push(Definition {
                file,
                parameters: None,
                default: None,
                alias: Some(body_text.to_vec()),
                sites: Vec::new(),
                body,
            });
            return;
        }

        let mut default = None;
        let parameters = if node.kind() == "old_command_definition" {
            parse_parameter_text(&content[declaration.end_byte()..implementation.start_byte()])
        } else if let Some(spec) = node.child_by_field_name("spec") {
            parse_argument_specification(inner(content, spec.byte_range()).1)
        } else {
            let count = node
                .child_by_field_name("argc")
                .and_then(|argc| argc.child_by_field_name("value"))
                .and_then(|value| std::str::from_utf8(&content[value.byte_range()]).ok())
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let mut parameters = vec![Parameter::Mandatory; count];
            if let Some(value) = node.child_by_field_name("default")
                && let Some(first) = parameters.first_mut()
            {
                *first = Parameter::Optional;
                default = Some(value.start_byte() + 1..value.end_byte() - 1);
            }
            Some(parameters)
        };

        let mut body_sites = Vec::new();
        self.collect(file, implementation, &mut body_sites);
        // The arguments of the invocations may be unknown, but the body itself can be resolved
        sites.extend(body_sites.iter().cloned());

        self.definitions.entry(name).or_default().push(Definition {
            file,
            parameters,
            default,
            body,
            sites: body_sites,
            alias: None,
        });
    }

    /// Returns the definition of a command that is used for the current variant.
    fn definition(&self, name: &[u8]) -> Option<&Definition> {
        let definitions = self.definitions.get(name)?;
        definitions.get(self.variant.min(definitions.len() - 1))
    }

    /// Resolves the file names used at `site` and marks the spaces that have to be replaced.
    /// Returns whether a file name refers to a renamed file.
    fn resolve_site(&mut self, site: &Site, arguments: &[Vec<Symbol>], depth: usize) -> bool {
        match site {
            Site::Path(file, range) => {
                let reference = self.resolve_text(*file, range.clone(), arguments, depth);
                self.mark(&reference)
            }
            Site::Environment(file, position) => {
                let content = self.files[*file].content;
                let Some(ranges) = scan_file_command(content, *position, 1) else {
                    return false;
                };
                let reference = self.resolve_text(*file, ranges[0].clone(), arguments, depth);
                self.mark(&reference)
            }
            Site::Invocation(file, name, position) => {
                self.resolve_invocation(*file, name, *position, arguments, depth)
            }
        }
    }

    fn resolve_invocation(
        &mut self,
        file: usize,
        name: &[u8],
        position: usize,
        arguments: &[Vec<Symbol>],
        depth: usize,
    ) -> bool {
        let Some(depth) = depth.checked_sub(1) else {
            return false;
        };
        let content = self.files[file].content;

        let Some(definition) = self.definition(name) else {
            // A command that is not defined in the submission
            let Some(&(_, count, index)) = FILE_COMMANDS.iter().find(|(n, ..)| *n == name) else {
                return false;
            };
            let Some(ranges) = scan_file_command(content, position, count) else {
                return false;
            };
            let reference = self.resolve_text(file, ranges[index].clone(), arguments, depth);
            return self.mark(&reference);
        };

        if let Some(alias) = &definition.alias {
            let alias = alias.clone();
            return self.resolve_invocation(file, &alias, position, arguments, depth);
        }

        let Some(parameters) = &definition.parameters else {
            return false;
        };
        // Without parameters, the body is resolved on its own
        if parameters.is_empty() || definition.sites.is_empty() {
            return false;
        }
        let Some(ranges) = scan_arguments(content, position, parameters) else {
            return false;
        };

        let definition_file = definition.file;
        let default = definition.default.clone();
        let sites = definition.sites.clone();
        let body = definition.body.clone();

        let resolved: Vec<Vec<Symbol>> = ranges
            .into_iter()
            .enumerate()
            .map(|(index, range)| match (range, &default) {
                (Some(range), _) => self.resolve_text(file, range, arguments, depth),
                (None, Some(default)) if index == 0 => {
                    self.resolve_text(definition_file, default.clone(), &[], depth)
                }
                _ => vec![Symbol::Unknown],
            })
            .collect();

        let mut found = false;
        for site in &sites {
            if self.resolve_site(site, &resolved, depth) {
                found = true;
                self.check_other_uses(name, definition_file, &body, &sites, &resolved);
            }
        }
        found
    }

    /// Resolves the text at `range`, in which `arguments` are the values of the parameters.
    fn resolve_text(
        &self,
        file: usize,
        range: Range<usize>,
        arguments: &[Vec<Symbol>],
        depth: usize,
    ) -> Vec<Symbol> {
        let content = &self.files[file].content[..range.end];
        let mut symbols = Vec::new();
        let mut i = range.start;

        while i < content.len() {
            match content[i] {
                b'#' => {
                    let hashes = content[i..].iter().take_while(|b| **b == b'#').count();
                    i += hashes;
                    let argument = content
                        .get(i)
                        .filter(|b| b.is_ascii_digit())
                        .map(|b| usize::from(b - b'0'));
                    i += usize::from(argument.is_some());
                    // `##1` is a parameter of a nested definition
                    match argument
                        .filter(|_| hashes == 1)
                        .and_then(|n| arguments.get(n.checked_sub(1)?))
                    {
                        Some(argument) => symbols.extend_from_slice(argument),
                        None => symbols.push(Symbol::Unknown),
                    }
                }
                b'\\' => {
                    let start = i;
                    i = control_sequence_end(content, i);
                    let name = &content[start..i];
                    if name.len() > 1 && is_letter(name[1]) {
                        // TeX skips the spaces after a control word
                        while i < content.len() && content[i].is_ascii_whitespace() {
                            i += 1;
                        }
                    }
                    match self.definition(name) {
                        Some(definition)
                            if depth > 0
                                && definition.alias.is_none()
                                && definition.parameters.as_ref().is_some_and(Vec::is_empty) =>
                        {
                            symbols.extend(self.resolve_text(
                                definition.file,
                                definition.body.clone(),
                                &[],
                                depth - 1,
                            ));
                        }
                        _ => symbols.push(Symbol::Unknown),
                    }
                }
                b'%' => i = skip_comment(content, i),
                // Quotes only group the file name
                b'"' => i += 1,
                byte => {
                    symbols.push(Symbol::Byte(byte, file, i));
                    i += 1;
                }
            }
        }

        symbols
    }

    /// Marks the spaces of a resolved reference if it refers to a renamed file or directory.
    fn mark(&mut self, reference: &[Symbol]) -> bool {
        let is_space =
            |symbol: &Symbol| matches!(symbol, Symbol::Byte(b, ..) if b.is_ascii_whitespace());
        let Some(start) = reference.iter().position(|s| !is_space(s)) else {
            return false;
        };
        let end = reference
            .iter()
            .rposition(|s| !is_space(s))
            .unwrap_or(start);
        let reference = &reference[start..=end];

        let pattern: Vec<Option<u8>> = reference
            .iter()
            .map(|symbol| match symbol {
                Symbol::Byte(byte, ..) => Some(*byte),
                Symbol::Unknown => None,
            })
            .collect();
        if !self.renames.is_referenced_by(&pattern) {
            return false;
        }

        for symbol in reference {
            if let Symbol::Byte(b' ', file, position) = symbol {
                self.edits[*file].insert(*position);
            }
        }
        true
    }

    /// Remembers the command if an argument that was rewritten is not only used as file name.
    fn check_other_uses(
        &mut self,
        name: &[u8],
        file: usize,
        body: &Range<usize>,
        sites: &[Site],
        arguments: &[Vec<Symbol>],
    ) {
        let content = &self.files[file].content[..body.end];
        let in_path = |position: usize| {
            sites.iter().any(|site| match site {
                Site::Path(_, range) => range.contains(&position),
                // Arguments that are passed on are checked for the invoked command
                Site::Invocation(_, name, start) => {
                    let passes_on = self.definition(name).is_some()
                        || FILE_COMMANDS.iter().any(|(n, ..)| *n == name.as_slice());
                    passes_on && (*start..arguments_end(content, *start)).contains(&position)
                }
                Site::Environment(_, start) => {
                    (*start..arguments_end(content, *start)).contains(&position)
                }
            })
        };

        for (index, argument) in arguments.iter().enumerate() {
            let rewritten = argument.iter().any(|symbol| {
                matches!(symbol, Symbol::Byte(b' ', file, position)
                    if self.edits[*file].contains(position))
            });
            let placeholder = [b'#', b'1' + index as u8];
            if rewritten
                && content[body.clone()]
                    .windows(2)
                    .enumerate()
                    .any(|(offset, w)| w == placeholder && !in_path(body.start + offset))
            {
                self.ambiguous.insert(name.to_vec());
                return;
            }
        }
    }
}

/// Returns the range and text of a node without the braces around it, if there are any.
fn inner(content: &[u8], range: Range<usize>) -> (Range<usize>, &[u8]) {
    let text = &content[range.clone()];
    match text {
        [b'{', .., b'}'] => (
            range.start + 1..range.end - 1,
            text[1..text.len() - 1].trim_ascii(),
        ),
        _ => (range, text),
    }
}

/// Parses the parameter text of `\def`, e.g. `#1#2`. Delimited parameters are not supported.
fn parse_parameter_text(text: &[u8]) -> Option<Vec<Parameter>> {
    let text = text.trim_ascii();
    text.chunks(2)
        .enumerate()
        .all(|(index, chunk)| index < 9 && chunk == [b'#', b'1' + index as u8])
        .then(|| vec![Parameter::Mandatory; text.len() / 2])
}

/// Parses the argument specification of `\NewDocumentCommand`, e.g. `s O{2cm} m`.
fn parse_argument_specification(spec: &[u8]) -> Option<Vec<Parameter>> {
    let mut parameters = Vec::new();
    let mut i = 0;

    while i < spec.len() {
        match spec[i] {
            b'm' => parameters.push(Parameter::Mandatory),
            b's' => parameters.push(Parameter::Star),
            b'o' => parameters.push(Parameter::Optional),
            b'O' => {
                parameters.push(Parameter::Optional);
                i = skip_blank(spec, i + 1);
                i = group_end(spec, i, b'{', b'}')?;
                continue;
            }
            // `+` allows paragraphs, `!` forbids spaces before an optional argument
            b'+' | b'!' => (),
            b if b.is_ascii_whitespace() => (),
            _ => return None,
        }
        i += 1;
    }

    Some(parameters)
}

/// Returns the content of the mandatory arguments of a command that loads a file,
/// skipping `*`, overlay specifications (`<...>`) and options (`[...]`).
fn scan_file_command(content: &[u8], start: usize, count: usize) -> Option<Vec<Range<usize>>> {
    let mut position = start;
    loop {
        position = skip_blank(content, position);
        position = match content.get(position)? {
            b'*' => position + 1,
            b'<' => group_end(content, position, b'<', b'>')?,
            b'[' => group_end(content, position, b'[', b']')?,
            _ => break,
        };
    }

    scan_arguments(content, position, &vec![Parameter::Mandatory; count])?
        .into_iter()
        .collect()
}

/// Returns the content of the arguments of a command, `None` for arguments that are omitted.
/// Fails if a mandatory argument is not enclosed in braces.
fn scan_arguments(
    content: &[u8],
    start: usize,
    parameters: &[Parameter],
) -> Option<Vec<Option<Range<usize>>>> {
    let mut position = start;
    let mut arguments = Vec::with_capacity(parameters.len());

    for parameter in parameters {
        let begin = skip_blank(content, position);
        let next = content.get(begin);
        let group = match parameter {
            Parameter::Mandatory => Some((b'{', b'}')),
            Parameter::Optional => (next == Some(&b'[')).then_some((b'[', b']')),
            Parameter::Star => {
                if next == Some(&b'*') {
                    position = begin + 1;
                }
                None
            }
        };

        arguments.push(match group {
            Some((open, close)) => {
                position = group_end(content, begin, open, close)?;
                Some(begin + 1..position - 1)
            }
            None => None,
        });
    }

    Some(arguments)
}

/// Returns the position after all arguments (in braces or brackets) that start at `start`.
fn arguments_end(content: &[u8], start: usize) -> usize {
    let mut end = start;
    loop {
        let begin = skip_blank(content, end);
        let next = match content.get(begin) {
            Some(b'{') => group_end(content, begin, b'{', b'}'),
            Some(b'[') => group_end(content, begin, b'[', b']'),
            _ => None,
        };
        match next {
            Some(next) => end = next,
            None => return end,
        }
    }
}

/// Returns the position after the group that opens at `start`. Delimiters in nested braces,
/// comments and control symbols (e.g. `\}`) do not count.
fn group_end(content: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    if content.get(start) != Some(&open) {
        return None;
    }

    let mut braces = 0usize;
    let mut i = start + 1;
    while i < content.len() {
        match content[i] {
            b'\\' => {
                i = control_sequence_end(content, i);
                continue;
            }
            b'%' => {
                i = skip_comment(content, i);
                continue;
            }
            byte if byte == close && braces == 0 => return Some(i + 1),
            b'{' => braces += 1,
            b'}' => braces = braces.checked_sub(1)?,
            _ => (),
        }
        i += 1;
    }

    None
}

/// Skips whitespace and comments between arguments, but not the end of a paragraph.
fn skip_blank(content: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut newlines = 0;
    while let Some(&byte) = content.get(i) {
        match byte {
            b'\n' => {
                newlines += 1;
                if newlines > 1 {
                    return start;
                }
                i += 1;
            }
            b'%' => i = skip_comment(content, i),
            b if b.is_ascii_whitespace() => i += 1,
            _ => break,
        }
    }
    i
}

/// Returns the position after the comment at `start`, including its newline and the
/// indentation of the next line, which TeX skips.
fn skip_comment(content: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < content.len() && content[i] != b'\n' {
        i += 1;
    }
    i = (i + 1).min(content.len());
    while matches!(content.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    i
}

/// Returns the position after the control sequence that starts at `start`.
fn control_sequence_end(content: &[u8], start: usize) -> usize {
    let mut end = start + 1;
    while end < content.len() && is_letter(content[end]) {
        end += 1;
    }
    if end == start + 1 {
        end += 1;
    }
    end.min(content.len())
}

/// Letters of control words with `\makeatletter` in effect.
fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'@'
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::parsing::parse;

    /// Rewrites the references in all sources, unchanged sources are returned as they are.
    fn rewrite(paths: &[&str], sources: &[&str]) -> Vec<String> {
        let renames = FileRenames::new(paths.iter().map(Path::new));
        let trees: Vec<_> = sources
            .iter()
            .map(|s| parse(s.as_bytes()).unwrap())
            .collect();
        let files: Vec<_> = sources
            .iter()
            .zip(&trees)
            .map(|(source, tree)| ReferencingFile {
                content: source.as_bytes(),
                root: tree.root_node(),
                filename: "test.tex",
            })
            .collect();

        rewrite_references(&files, &renames)
            .into_iter()
            .zip(sources)
            .map(|(rewritten, source)| match rewritten {
                Some(content) => String::from_utf8(content).unwrap(),
                None => source.to_string(),
            })
            .collect()
    }

    fn check(source: &str, expected: &str) {
        let paths = ["figs/my plot.png", "my figs/x y.png", "my figs/z.png"];
        assert_eq!(rewrite(&paths, &[source]), [expected], "{source}");
    }

    #[test]
    fn rewrites_arguments_of_custom_commands() {
        for definition in [
            r"\newcommand{\fig}[1]{\includegraphics{#1}}",
            r"\newcommand\fig[1]{\includegraphics[width=1cm]{figs/#1.png}}",
            r"\newcommand{\fig}[1]{\includegraphics*[width=1cm]{#1}}",
            r"\newcommand{\fig}[1]{\begin{overpic}[width=1cm]{#1}\end{overpic}}",
            r"\newcommand{\fig}[1]{\adjustimage{width=1cm}{#1}}",
            r"\NewDocumentCommand{\fig}{s O{1cm} m}{\includegraphics[width=#2]{#3}}",
            r"\def\fig#1{\includegraphics{#1}}",
            r"\let\fig\includegraphics",
            r"\let\fig=\includegraphics",
            r"\newcommand{\inner}[2]{\includegraphics[width=#1]{#2}}\newcommand{\fig}[1]{\inner{1cm}{#1}}",
        ] {
            check(
                &format!("{definition}\n\\fig{{my plot}} my plot\n"),
                &format!("{definition}\n\\fig{{my_plot}} my plot\n"),
            );
        }
    }

    #[test]
    fn rewrites_only_the_argument_with_the_file_name() {
        check(
            r"\newcommand{\fig}[3][1cm]{\includegraphics[width=#1]{#2}\caption{#3}}
\fig{my plot}{my plot}
\fig[2cm]{my plot}{my plot}",
            r"\newcommand{\fig}[3][1cm]{\includegraphics[width=#1]{#2}\caption{#3}}
\fig{my_plot}{my plot}
\fig[2cm]{my_plot}{my plot}",
        );
    }

    #[test]
    fn rewrites_the_body_of_commands_used_in_file_names() {
        check(
            r"\newcommand{\figdir}{my figs}
\graphicspath{{\figdir/}}
\includegraphics{\figdir/z}",
            r"\newcommand{\figdir}{my_figs}
\graphicspath{{\figdir/}}
\includegraphics{\figdir/z}",
        );
        // The body and the argument contribute to the name
        check(
            r"\newcommand{\fig}[1]{\includegraphics{my figs/#1}}\fig{x y}\fig{z}",
            r"\newcommand{\fig}[1]{\includegraphics{my_figs/#1}}\fig{x_y}\fig{z}",
        );
        // The default value of an argument
        check(
            r"\newcommand{\fig}[2][my figs]{\includegraphics{#1/#2}}\fig{z}",
            r"\newcommand{\fig}[2][my_figs]{\includegraphics{#1/#2}}\fig{z}",
        );
    }

    #[test]
    fn considers_all_definitions_of_a_redefined_command() {
        check(
            r"\newcommand{\d}{my figs}\includegraphics{\d/z}\renewcommand{\d}{figs}\includegraphics{\d/my plot}",
            r"\newcommand{\d}{my_figs}\includegraphics{\d/z}\renewcommand{\d}{figs}\includegraphics{\d/my_plot}",
        );
    }

    #[test]
    fn unknown_commands_match_anything() {
        // TeX skips the space after the command, it is not a part of the file name
        check(
            r"\includegraphics{\jobname /my plot}",
            r"\includegraphics{\jobname /my_plot}",
        );
        check(
            r"\includegraphics{\jobname/no plot}",
            r"\includegraphics{\jobname/no plot}",
        );
    }

    #[test]
    fn rewrites_quoted_names_and_uncommon_commands() {
        check(
            r#"\includegraphics{"my plot.png"}\includegraphics{"figs/my plot".png}"#,
            r#"\includegraphics{"my_plot.png"}\includegraphics{"figs/my_plot".png}"#,
        );
        check(
            r"\includegraphics*{my plot}\adjincludegraphics[width=1cm]{my plot}",
            r"\includegraphics*{my_plot}\adjincludegraphics[width=1cm]{my_plot}",
        );
        check(
            r"\begin{overpic}[width=1cm]{my plot}\put(1,1){my plot}\end{overpic}",
            r"\begin{overpic}[width=1cm]{my_plot}\put(1,1){my plot}\end{overpic}",
        );
    }

    #[test]
    fn definitions_apply_across_files() {
        assert_eq!(
            rewrite(
                &["figs/my plot.png"],
                &[
                    r"\newcommand{\fig}[1]{\includegraphics{#1}}",
                    r"\fig{my plot}"
                ]
            ),
            [
                r"\newcommand{\fig}[1]{\includegraphics{#1}}",
                r"\fig{my_plot}"
            ]
        );
    }

    #[test]
    fn keeps_text_that_is_not_a_file_name() {
        for source in [
            r"\newcommand{\note}[1]{\textbf{#1}}\note{my plot}",
            r"\newcommand{\name}{my plot}\name",
            r"\textbf{my plot}",
            // Delimited parameters are not supported
            r"\def\fig#1;{\includegraphics{#1}}\fig my plot;",
            // Recursive definitions end
            r"\newcommand{\a}[1]{\a{#1}}\a{my plot}",
            "\\newcommand{\\fig}[1]{\\includegraphics{#1}}\n% \\fig{my plot}\n",
        ] {
            check(source, source);
        }
    }
}

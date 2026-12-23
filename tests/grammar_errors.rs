#[cfg(test)]
mod tests {
    use alc_ng::cleaner::config::CleanerConfig;
    use alc_ng::cleaner::submission::parsed_file::ContentStripper;
    use alc_ng::helper::ContainsByteSlice;
    use alc_ng::parsing::parse;
    use std::sync::Arc;

    #[test]
    fn item_with_paranthesis_in_square_brackets() {
        let input = br#"
            \begin{itemize}
                \item[(i)] bar
                \item[(ii)] baz
            \end{itemize}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn author_with_square_brackets() {
        let input = br#"
\author{Christian Alber\footnotemark[1] \and Chupeng Ma\footnotemark[2]
				\and
                     Robert Scheichl\footnotemark[3]
                     }"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn input_without_curly_brackets() {
        let input = br#"\input asd"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn newcommand_with_env_inside() {
        let input = br#"\newcommand{\ben}{\begin{enumerate}}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn item_with_inline_math() {
        let input = br#"
            \begin{enumerate}
                \item [$B_1:$]
                \item [$$B_1:$$]
            \end{enumerate}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn item_with_curly_group() {
        let input = br#"
            \begin{enumerate}
                \item [{$B_1:$}]
                \item [{{$$B_1:$$}}]
            \end{enumerate}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn caption_cmd_in_newcommand() {
        let input = br#"\newcommand{\tabcaption}{\caption}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn label_with_parantheses() {
        let input = br#"\label{f(opt)-table}\ref{f(opt)-table}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn array_with_if() {
        let input = br#"$$\begin{array}{rc}
        \iff
        \end{array}$$
"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn unbalanced_math_delimiters_in_environment_definition() {
        let input = br#"
\renewenvironment{cases}{%
  \left\{\def\arraystretch{1.2}% remove me
  \array{@{}l@{\quad}l@{}}%
}{%
  \endarray\right.%
}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        let stripped = stripped.unwrap();
        assert!(stripped.contains_slice(br"\left\{"));
        assert!(stripped.contains_slice(br"\right."));
        assert!(!stripped.contains_slice(b"remove me"));
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn unbalanced_math_delimiters_in_def() {
        let input = br#"
\def\open{\left( x}
\def\close{y \right)}
\newcommand{\bigopen}{\bigl[}
$\open \close \bigopen z \bigr]$"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(stripped.is_some());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn nested_math_delimiters() {
        let input = br#"$\left( a \left[ b \right] c \right)$ text % remove me"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        let stripped = stripped.unwrap();
        assert!(stripped.contains_slice(br"\left( a \left[ b \right] c \right)"));
        assert!(!stripped.contains_slice(b"remove me"));
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn def_with_delimited_parameters() {
        let input = br#"
\def\tik#1:{%
  \putrule from #1 -2 to #1 +2}
\def\Tik#1,#2:{% remove me
  \put {$#2$} [b] at #1 5}
\def\ax(#1){\hbox{({#1})}}
\def\foo#1\par{#1}
$\ax(I1)$ \Tik 1,2:"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        let stripped = stripped.unwrap();
        assert!(stripped.contains_slice(br"\def\tik#1:{"));
        assert!(stripped.contains_slice(br"\def\Tik#1,#2:{"));
        assert!(stripped.contains_slice(br"\def\ax(#1){\hbox{({#1})}}"));
        assert!(stripped.contains_slice(br"\def\foo#1\par{#1}"));
        assert!(!stripped.contains_slice(b"remove me"));
        assert!(_deletion_stats.comment_definitions.is_empty());
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn def_without_parameters_is_cleaned() {
        let input = br#"\def\foo{bar % remove me
}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        let stripped = stripped.unwrap();
        assert!(stripped.contains_slice(br"\def\foo{bar"));
        assert!(!stripped.contains_slice(b"remove me"));
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    #[test]
    fn newcommand_for_active_character() {
        let input = br#"
\catcode`\"\active
\newcommand{"}[2]{{}_{#1}{#2}}
\newcommand{\sumo}[1]{\ldots+"2{#1}+"1{#1}+"0{#1}}"#;
        let tree = parse(input).unwrap();
        let (stripped, _deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        let stripped = stripped.unwrap();
        assert!(stripped.contains_slice(br#"\newcommand{"}[2]{{}_{#1}{#2}}"#));
        assert!(_deletion_stats.grammar_errors.is_empty());
    }

    /// Without the inner braces, `\graphicspath` does not parse; with `force`, the content
    /// is kept and the surrounding comments are still removed.
    #[test]
    fn malformed_graphicspath_is_kept() {
        let input = br"\graphicspath{figs/}
% comment
\graphicspath{\mydirs}
% comment two
Text
";
        let tree = parse(input).unwrap();

        assert!(
            ContentStripper::clean(
                input,
                tree.root_node(),
                "test.tex",
                Arc::new(CleanerConfig::default()),
            )
            .is_err()
        );

        let (stripped, deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig {
                force: true,
                ..Default::default()
            }),
        )
        .unwrap();

        assert!(!deletion_stats.grammar_errors.is_empty());
        assert_eq!(
            String::from_utf8(stripped.unwrap()).unwrap(),
            "\\graphicspath{figs/}\n\\graphicspath{\\mydirs}\nText\n"
        );
    }

    /// Key-value options may end with a comma and a value may be empty (arXiv 2303.12712).
    #[test]
    fn key_value_trailing_comma_and_empty_value() {
        let input = br#"\usepackage[
    margin=1.5cm,
    includefoot,
]{geometry}
\begin{minted}[breaklines, breaksymbol=, baselinestretch=1, fontsize=\tiny]{python}
x = 1 # comment
\end{minted}
"#;
        let tree = parse(input).unwrap();
        let (stripped, deletion_stats) = ContentStripper::clean(
            input,
            tree.root_node(),
            "test.tex",
            Arc::new(CleanerConfig::default()),
        )
        .unwrap();

        assert!(deletion_stats.grammar_errors.is_empty());
        let stripped = stripped.unwrap();
        assert!(stripped.contains_slice(b"breaksymbol=, baselinestretch=1"));
        assert!(stripped.contains_slice(b"x = 1 # comment"));
    }
}

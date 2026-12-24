//! Conservative CST-driven formatting primitives.
//!
//! Formatting emits only conservative indentation and local-spacing edits. It
//! never rewrites token spelling, comments, line endings, or bytes inside
//! strings. This gives the language server a safe document/range/on-type
//! foundation while keeping formatting valid for incomplete source.

use std::ops::Range;

use super::{Parse, SyntaxKind};

/// Formatting configuration independent of any editor protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    /// Number of spaces per indentation level.
    pub indent_width: usize,
    /// Use tabs instead of spaces when inserting indentation.
    pub use_tabs:     bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indent_width: 4,
            use_tabs:     false,
        }
    }
}

/// A protocol-independent text edit in UTF-8 offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    /// Replaced UTF-8 byte range.
    pub range:       Range<usize>,
    /// Replacement text.
    pub replacement: String,
}

/// Formats the complete document's indentation conservatively.
#[must_use]
pub fn format_document(parse: &Parse, options: FormatOptions) -> Vec<TextEdit> {
    format_range(parse, 0..parse.text().len(), options)
}

/// Formats only lines intersecting a UTF-8 range.
#[must_use]
pub fn format_range(parse: &Parse, range: Range<usize>, options: FormatOptions) -> Vec<TextEdit> {
    let text = parse.text();
    let start = clamp_boundary(text, range.start.min(text.len()));
    let end = clamp_boundary(text, range.end.min(text.len()).max(start)).max(start);
    let mut edits = Vec::new();
    let mut depth = 0usize;
    let root = parse.root();
    let brace_tokens = root
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == SyntaxKind::Punctuation)
        .filter_map(|token| {
            let value = token.text().to_string();
            if value == "{" || value == "}" {
                Some((usize::from(token.text_range().start()), value))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let mut brace_index = 0usize;

    let mut line_start = 0usize;
    for line in text.split_inclusive(['\n', '\r']) {
        let content_end = line_start + line.trim_end_matches(['\n', '\r']).len();
        let line_end = line_start + line.len();
        while brace_index < brace_tokens.len() {
            let Some((brace_offset, brace_text)) = brace_tokens.get(brace_index) else {
                break;
            };
            if *brace_offset >= line_start {
                break;
            }
            if brace_text == "{" {
                depth = depth.saturating_add(1);
            } else {
                depth = depth.saturating_sub(1);
            }
            brace_index += 1;
        }
        let first_nonspace = text[line_start..content_end]
            .char_indices()
            .find(|(_, character)| !character.is_whitespace())
            .map_or(content_end, |(offset, _)| line_start + offset);
        let mut line_depth = depth;
        if text[first_nonspace..content_end].starts_with('}') {
            line_depth = line_depth.saturating_sub(1);
        }
        if line_start < end
            && content_end >= start
            && content_end > line_start
            && line_start >= start
            && first_nonspace <= end
            && (first_nonspace > line_start || line_depth > 0)
        {
            let replacement = indentation(line_depth, options);
            if text[line_start..first_nonspace] != replacement {
                edits.push(TextEdit {
                    range: line_start..first_nonspace,
                    replacement,
                });
            }
        }
        while brace_index < brace_tokens.len() {
            let Some((brace_offset, brace_text)) = brace_tokens.get(brace_index) else {
                break;
            };
            if *brace_offset >= line_end {
                break;
            }
            if brace_text == "{" {
                depth = depth.saturating_add(1);
            } else {
                depth = depth.saturating_sub(1);
            }
            brace_index += 1;
        }
        line_start = line_end;
    }
    edits.extend(local_spacing_edits(parse, start..end));
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    edits.dedup_by(|left, right| left.range == right.range);
    edits
}

/// Formats after a trigger character. Only a newline or brace trigger can alter
/// indentation, so arbitrary typing never causes text churn.
#[must_use]
pub fn format_on_type(
    parse: &Parse,
    utf8_offset: usize,
    trigger: char,
    options: FormatOptions,
) -> Vec<TextEdit> {
    if !matches!(trigger, '\n' | '\r' | '{' | '}') {
        return Vec::new();
    }
    let offset = clamp_boundary(parse.text(), utf8_offset.min(parse.text().len()));
    let line_start = parse.text()[..offset]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let line_end = parse.text()[offset..]
        .find(['\n', '\r'])
        .map_or(parse.text().len(), |newline| offset + newline);
    format_range(parse, line_start..line_end, options)
}

fn indentation(depth: usize, options: FormatOptions) -> String {
    if options.use_tabs {
        "\t".repeat(depth)
    } else {
        " ".repeat(depth.saturating_mul(options.indent_width))
    }
}

fn clamp_boundary(text: &str, mut offset: usize) -> usize {
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[derive(Debug, Clone)]
struct FormatToken {
    kind:  SyntaxKind,
    start: usize,
    end:   usize,
    text:  String,
}

fn local_spacing_edits(parse: &Parse, range: Range<usize>) -> Vec<TextEdit> {
    let source = parse.text();
    let mut tokens = Vec::new();
    for element in parse.root().descendants_with_tokens() {
        let Some(token) = element.into_token() else {
            continue;
        };
        if matches!(
            token.kind(),
            SyntaxKind::Whitespace
                | SyntaxKind::LineComment
                | SyntaxKind::BlockComment
                | SyntaxKind::Eof
        ) {
            continue;
        }
        let token_range = token.text_range();
        tokens.push(FormatToken {
            kind:  token.kind(),
            start: usize::from(token_range.start()),
            end:   usize::from(token_range.end()),
            text:  token.text().to_string(),
        });
    }
    let mut edits = Vec::new();
    for (index, pair) in tokens.windows(2).enumerate() {
        let [left, right] = pair else {
            continue;
        };
        if left.end > right.start || right.start > source.len() {
            continue;
        }
        let gap = &source[left.end..right.start];
        if gap.contains(['\n', '\r']) || gap.chars().any(|character| !character.is_whitespace()) {
            continue;
        }
        let before_left = index
            .checked_sub(1)
            .and_then(|previous| tokens.get(previous));
        let desired = desired_gap(left, right, before_left);
        if desired.is_none() || !range_contains(&range, left.end..right.start) {
            continue;
        }
        let replacement = desired.unwrap_or_default();
        if gap != replacement {
            edits.push(TextEdit {
                range: left.end..right.start,
                replacement,
            });
        }
    }
    edits
}

fn desired_gap(
    left: &FormatToken,
    right: &FormatToken,
    before_left: Option<&FormatToken>,
) -> Option<String> {
    if left.text == "," {
        return (!matches!(right.text.as_str(), ")" | "]" | ";" | ",")).then(|| " ".to_string());
    }
    if right.text == "," || right.text == ";" || right.text == ")" || right.text == "]" {
        return Some(String::new());
    }
    if is_binary_or_assignment_operator(&left.text) && !is_prefix_operator(left, before_left) {
        return Some(" ".to_string());
    }
    if is_binary_or_assignment_operator(&right.text) && !is_prefix_operator(right, Some(left)) {
        return Some(" ".to_string());
    }
    if is_prefix_operator(right, Some(left)) && !matches!(left.text.as_str(), "(" | "[") {
        return Some(" ".to_string());
    }
    if right.text == "(" && matches!(left.text.as_str(), "if" | "while" | "for" | "switch") {
        return Some(" ".to_string());
    }
    if right.text == "{" && left.text != "{" && left.text != "(" {
        return Some(" ".to_string());
    }
    if left.text == ")" && right.text == "{" {
        return Some(" ".to_string());
    }
    if left.kind == SyntaxKind::Keyword
        && right.kind == SyntaxKind::Identifier
        && !matches!(left.text.as_str(), "if" | "while" | "for" | "switch")
    {
        return Some(" ".to_string());
    }
    None
}

fn is_prefix_operator(token: &FormatToken, before: Option<&FormatToken>) -> bool {
    if !matches!(token.text.as_str(), "+" | "-" | "!" | "~" | "++" | "--") {
        return false;
    }
    before.is_none_or(|previous| {
        matches!(
            previous.text.as_str(),
            "(" | "["
                | "{"
                | ","
                | ";"
                | ":"
                | "="
                | "+="
                | "-="
                | "*="
                | "/="
                | "%="
                | "&="
                | "|="
                | "^="
                | "<<="
                | ">>="
                | ">>>="
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "&&"
                | "||"
                | "&"
                | "|"
                | "^"
                | "=="
                | "!="
                | "<"
                | ">"
                | "<="
                | ">="
                | "<<"
                | ">>"
                | ">>>"
        ) || previous.kind == SyntaxKind::Keyword
    })
}

fn is_binary_or_assignment_operator(value: &str) -> bool {
    matches!(
        value,
        "=" | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "&="
            | "|="
            | "^="
            | "<<="
            | ">>="
            | ">>>="
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
            | "&&"
            | "||"
            | "&"
            | "|"
            | "^"
            | "=="
            | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "<<"
            | ">>"
            | ">>>"
    )
}

fn range_contains(outer: &Range<usize>, inner: Range<usize>) -> bool {
    inner.start >= outer.start && inner.end <= outer.end
}

#[cfg(test)]
mod tests {
    use nwscript::compiler::SourceId;

    use super::{FormatOptions, format_document, format_on_type, format_range};
    use crate::syntax::parse_text;

    #[test]
    fn formatter_only_changes_leading_indentation() {
        let parse = parse_text(SourceId::new(41), "void f(){\nreturn 1 ;\n}\n");
        let edits = format_document(&parse, FormatOptions::default());
        assert!(edits.iter().any(|edit| edit.replacement == "    "));
        assert!(edits.iter().any(|edit| edit.replacement.is_empty()));
        assert!(edits.iter().any(|edit| edit.replacement == " "));
    }

    #[test]
    fn formatter_preserves_comments_and_line_endings() {
        let parse = parse_text(SourceId::new(42), "void f() {\r\n// comment\r\n}\r\n");
        let edits = format_document(&parse, FormatOptions::default());
        assert!(edits.iter().all(|edit| !edit.replacement.contains('\n')));
    }

    #[test]
    fn local_spacing_is_idempotent_and_does_not_cross_comments() {
        let parse = parse_text(
            SourceId::new(43),
            "void f(int a,int b){ // keep\nreturn a+b;\n}",
        );
        let edits = format_document(&parse, FormatOptions::default());
        assert!(edits.iter().any(|edit| edit.replacement == " "));
        assert!(edits.iter().all(|edit| !edit.replacement.contains("keep")));
        let mut formatted = parse.text().to_string();
        for edit in edits.iter().rev() {
            formatted.replace_range(edit.range.clone(), &edit.replacement);
        }
        let reparsed = parse_text(SourceId::new(43), formatted);
        assert!(format_document(&reparsed, FormatOptions::default()).is_empty());
    }

    #[test]
    fn formatting_valid_source_preserves_strict_ncs_bytes() {
        let source = "void main(){int x=-1; x=x*-2; return;}";
        let parse = parse_text(SourceId::new(44), source);
        let edits = format_document(&parse, FormatOptions::default());
        let mut formatted = parse.text().to_string();
        for edit in edits.iter().rev() {
            formatted.replace_range(edit.range.clone(), &edit.replacement);
        }
        let before = nwscript::compiler::parse_text(SourceId::new(44), source, None)
            .expect("strict source parse");
        let after = nwscript::compiler::parse_text(SourceId::new(44), &formatted, None)
            .expect("formatted source parse");
        let before_bytes = nwscript::compiler::compile_script(
            &before,
            None,
            nwscript::compiler::CompileOptions::default(),
        )
        .expect("strict source compile")
        .ncs;
        let after_bytes = nwscript::compiler::compile_script(
            &after,
            None,
            nwscript::compiler::CompileOptions::default(),
        )
        .expect("formatted source compile")
        .ncs;
        assert_eq!(before_bytes, after_bytes);
    }

    #[test]
    fn range_and_on_type_formatting_stay_inside_requested_text() {
        let parse = parse_text(SourceId::new(45), "void f(){\nreturn 1;\n}\n");
        let range = 10..19;
        for edit in format_range(&parse, range.clone(), FormatOptions::default()) {
            assert!(super::range_contains(&range, edit.range));
        }
        for edit in format_on_type(&parse, 10, '\n', FormatOptions::default()) {
            assert!(edit.range.start >= 10);
            assert!(edit.range.end <= 19);
        }

        let incomplete = parse_text(SourceId::new(46), "void f( {\n/* unfinished");
        for edit in format_document(&incomplete, FormatOptions::default()) {
            assert!(incomplete.text().is_char_boundary(edit.range.start));
            assert!(incomplete.text().is_char_boundary(edit.range.end));
        }
    }
}

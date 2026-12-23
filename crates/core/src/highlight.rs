use pulldown_cmark_escape::escape_html;
use std::str::FromStr;
use std::sync::OnceLock;
use syntect::easy::ScopeRegionIterator;
use syntect::highlighting::ScopeSelectors;
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

// The classes of the parts of code, whose colors are in style.css, and the
// scopes that each holds. The selector that says most about a part wins.
const PARTS: [(&str, &str); 11] = [
    (
        "syn-quiet",
        "comment, punctuation, keyword.operator, meta.diff.header, meta.diff.range",
    ),
    ("syn-keyword", "keyword, storage"),
    (
        "syn-string",
        "string, punctuation.definition.string, markup.raw",
    ),
    ("syn-number", "constant.numeric"),
    (
        "syn-constant",
        "constant, support.constant, variable.language",
    ),
    (
        "syn-function",
        "entity.name.function, variable.function, support.function, support.macro",
    ),
    (
        "syn-type",
        "entity.name, entity.other.inherited-class, support.type, support.class",
    ),
    (
        "syn-name",
        "variable, entity.name.tag, entity.other.attribute-name",
    ),
    (
        "syn-added",
        "markup.inserted, punctuation.definition.inserted",
    ),
    (
        "syn-removed",
        "markup.deleted, punctuation.definition.deleted",
    ),
    ("syn-invalid", "invalid"),
];

struct Highlighter {
    syntaxes: SyntaxSet,
    parts: Vec<(&'static str, ScopeSelectors)>,
}

static HIGHLIGHTER: OnceLock<Highlighter> = OnceLock::new();

fn highlighter() -> &'static Highlighter {
    HIGHLIGHTER.get_or_init(|| Highlighter {
        syntaxes: SyntaxSet::load_defaults_newlines(),
        parts: PARTS
            .iter()
            .filter_map(|(class, scopes)| Some((*class, ScopeSelectors::from_str(scopes).ok()?)))
            .collect(),
    })
}

impl Highlighter {
    fn class_of(&self, scopes: &ScopeStack) -> Option<&'static str> {
        self.parts
            .iter()
            .filter_map(|(class, selectors)| {
                Some((selectors.does_match(scopes.as_slice())?, *class))
            })
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, class)| class)
    }

    fn write(&self, out: &mut String, syntax: &SyntaxReference, code: &str) {
        let mut parser = ParseState::new(syntax);
        let mut scopes = ScopeStack::new();
        for line in LinesWithEndings::from(code) {
            let Ok(ops) = parser.parse_line(line, &self.syntaxes) else {
                let _ = escape_html(&mut *out, line);
                continue;
            };
            let mut open = None;
            for (text, op) in ScopeRegionIterator::new(&ops, line) {
                let _ = scopes.apply(op);
                if text.is_empty() {
                    continue;
                }
                // A space has no color, so it does not end a part.
                let class = if text.trim().is_empty() {
                    open
                } else {
                    self.class_of(&scopes)
                };
                if class != open {
                    if open.is_some() {
                        out.push_str("</span>");
                    }
                    if let Some(class) = class {
                        out.push_str("<span class=\"");
                        out.push_str(class);
                        out.push_str("\">");
                    }
                    open = class;
                }
                let _ = escape_html(&mut *out, text);
            }
            if open.is_some() {
                out.push_str("</span>");
            }
        }
    }
}

fn lang_token(info: &str) -> &str {
    info.split_whitespace().next().unwrap_or("").trim()
}

pub fn render_code_block(info: &str, code: &str) -> String {
    let lang = lang_token(info);
    let mut out = String::new();
    let mut escaped_lang = String::new();
    let _ = escape_html(&mut escaped_lang, lang);

    // Mermaid fences stay plain `<pre><code class="language-mermaid">` so
    // the Mermaid script finds and renders them into SVGs.
    if lang.eq_ignore_ascii_case("mermaid") {
        out.push_str("<pre><code class=\"language-mermaid\">");
        let _ = escape_html(&mut out, code);
        out.push_str("</code></pre>\n");
        return out;
    }

    out.push_str("<div class=\"code-block\"");
    if !lang.is_empty() {
        out.push_str(" data-lang=\"");
        out.push_str(&escaped_lang);
        out.push('"');
    }
    let metadata =
        shlex::split(info.trim_start().strip_prefix(lang).unwrap_or("")).unwrap_or_default();
    if lang.eq_ignore_ascii_case("diff") && metadata.iter().any(|word| word == "viewer=pierre") {
        out.push_str(" data-pierre-patch");
    }
    out.push_str("><div class=\"code-head\">");
    if let Some(path) = metadata
        .iter()
        .find_map(|word| word.strip_prefix("path="))
        .filter(|path| !path.is_empty())
    {
        out.push_str("<span class=\"code-path\">");
        let _ = escape_html(&mut out, path);
        out.push_str("</span>");
    }
    if !lang.is_empty() {
        out.push_str("<span class=\"code-lang\">");
        out.push_str(&escaped_lang);
        out.push_str("</span>");
    } else {
        out.push_str("<span class=\"code-lang\">text</span>");
    }
    out.push_str(
        "<button type=\"button\" class=\"code-copy\" data-copy-code>Copy</button></div><pre><code",
    );
    if !lang.is_empty() {
        out.push_str(" class=\"language-");
        out.push_str(&escaped_lang);
        out.push('"');
    }
    out.push('>');

    let hl = highlighter();
    let syntax = (!lang.is_empty()).then(|| {
        hl.syntaxes
            .find_syntax_by_token(lang)
            .or_else(|| hl.syntaxes.find_syntax_by_extension(lang))
    });
    if let Some(Some(syntax)) = syntax {
        hl.write(&mut out, syntax, code);
    } else {
        let _ = escape_html(&mut out, code);
    }

    out.push_str("</code></pre></div>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_escapes_scripts_and_leaves_mermaid_plain() {
        let rust = render_code_block(
            "rust",
            "fn main() { let x = \"<script>alert(1)</script>\"; }\n",
        );
        assert!(rust.contains("class=\"code-block\""), "{rust}");
        assert!(rust.contains("data-copy-code"), "{rust}");
        for part in [
            "<span class=\"syn-keyword\">fn </span>",
            "<span class=\"syn-function\">main</span>",
            "<span class=\"syn-string\">&quot;&lt;script&gt;",
        ] {
            assert!(rust.contains(part), "{part}: {rust}");
        }
        assert!(!rust.contains("<script>alert(1)"), "{rust}");

        let mermaid = render_code_block("mermaid", "flowchart LR\n  A --> B\n");
        assert!(mermaid.contains("<pre><code class=\"language-mermaid\">"));
        assert!(!mermaid.contains("data-copy-code"));
    }

    #[test]
    fn each_part_of_code_has_a_class_and_its_text_stays() {
        assert_eq!(highlighter().parts.len(), PARTS.len());
        let line = |info: &str, code: &str| {
            let html = render_code_block(info, code);
            html.split_once("<pre>").unwrap().1.to_string()
        };
        let part = |class: &str, text: &str| format!("<span class=\"syn-{class}\">{text}</span>");
        let json = line("json", "{ \"rows\": 12, \"ready\": true }\n");
        assert!(json.contains(&part("number", "12")), "{json}");
        assert!(json.contains(&part("constant", "true ")), "{json}");
        let diff = line("diff", "-old\n+other\n same\n");
        assert!(diff.contains("<span class=\"syn-removed\">-old"), "{diff}");
        assert!(diff.contains("<span class=\"syn-added\">+other"), "{diff}");
        let html = line("html", "<p class=\"a\">x</p>\n");
        assert!(html.contains(&part("name", "p")), "{html}");
        let comment = line("rust", "// a note\nstruct Export { a: u8 }\n");
        assert!(
            comment.contains("<span class=\"syn-quiet\">// a note"),
            "{comment}"
        );
        assert!(comment.contains(&part("type", "Export ")), "{comment}");
        let tag = regex::Regex::new("<[^>]*>").unwrap();
        assert_eq!(
            tag.replace_all(&comment, ""),
            "// a note\nstruct Export { a: u8 }\n\n"
        );
    }
}

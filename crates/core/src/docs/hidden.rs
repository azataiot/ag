// The lines of a text that its page does not show, such as a comment, a link
// definition or a frontmatter field. A person approves the bytes of a file, so
// the page lists these beside the Approve. A line counts as shown only when
// this can tell that it is, and any doubt lists it.

use super::frontmatter::body;
use super::questions::{ParsedQuestions, extract_questions, question_token};
use super::render::{markdown_options, safe_url};
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Parser, Tag, TagEnd};
use std::collections::BTreeSet;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenLine {
    // From 1, in the file.
    pub number: usize,
    // The line, with a character that shows nothing as its code point.
    pub text: String,
}

/// The hidden lines of a doc's own text, where the header of the page shows
/// some of the frontmatter and a question block is a card. `html` is the
/// rendered body, with the questions not yet in it.
pub fn hidden_in_doc(text: &str, html: &str) -> Vec<HiddenLine> {
    let content = body(text);
    let front = &text[..text.len() - content.len()];
    let parsed = extract_questions(content, 0);
    let mut hidden = hidden_front(front);
    let first = front.matches('\n').count();
    hidden.extend(in_body(&parsed, html).into_iter().map(|line| first + line));
    hidden.extend(in_questions(content, &parsed, html).map(|line| first + line));
    listed(text, hidden)
}

/// The hidden lines of a markdown file, whose page shows the frontmatter as it
/// is written.
pub fn hidden_in_file(text: &str, html: &str) -> Vec<HiddenLine> {
    let content = body(text);
    let first = text[..text.len() - content.len()].matches('\n').count();
    let parsed = ParsedQuestions {
        markdown: content.to_string(),
        ..Default::default()
    };
    let hidden = in_body(&parsed, html).into_iter().map(|line| first + line);
    listed(text, hidden.collect())
}

/// The lines of a text that a page shows as it is, where only a character can
/// be hidden.
pub fn hidden_in_source(text: &str) -> Vec<HiddenLine> {
    listed(text, BTreeSet::new())
}

/// Every line of a text.
pub fn all_lines(text: &str) -> Vec<HiddenLine> {
    listed(text, (0..text.lines().count()).collect())
}

fn listed(text: &str, mut hidden: BTreeSet<usize>) -> Vec<HiddenLine> {
    let lines: Vec<&str> = text.split('\n').collect();
    let is_odd = |line: &&str| shows_nothing(line.strip_suffix('\r').unwrap_or(line));
    hidden.extend((0..lines.len()).filter(|&at| is_odd(&lines[at])));
    hidden
        .into_iter()
        .filter_map(|at| Some((at, lines.get(at)?.trim_end())))
        .filter(|(_, line)| !line.is_empty())
        .map(|(at, line)| HiddenLine {
            number: at + 1,
            text: spelled(line),
        })
        .collect()
}

// A character that a browser draws as nothing, or that moves the ones beside
// it. The joiners and marks of a script that needs them are not in it.
fn is_invisible(c: char) -> bool {
    (c.is_control() && !matches!(c, '\t' | '\n'))
        || matches!(u32::from(c),
            0xAD | 0x34F | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B
            | 0x2028..=0x202E | 0x2060..=0x206F | 0x2800 | 0x3164 | 0xFE00..=0xFE0D | 0xFEFF
            | 0xFFA0 | 0xFFF0..=0xFFFB | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF)
}

fn is_joiner(c: char) -> bool {
    matches!(u32::from(c), 0x61C | 0x200C..=0x200F | 0xFE0E | 0xFE0F)
}

/// Whether a text has a character that shows nothing, so that it can say what
/// a reader does not see.
pub fn shows_nothing(text: &str) -> bool {
    let (mut before, mut joiners) = (None, 0);
    for c in text.chars() {
        joiners = if is_joiner(c) { joiners + 1 } else { 0 };
        // A joiner between Latin letters joins nothing.
        let idle = matches!(c, '\u{200C}' | '\u{200D}')
            && before.is_some_and(|b: char| b.is_ascii_alphanumeric());
        if is_invisible(c) || idle || joiners > 2 {
            return true;
        }
        before = Some(c);
    }
    false
}

fn spelled(line: &str) -> String {
    let odd = shows_nothing(line);
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if is_invisible(c) || odd && is_joiner(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

// The header of a doc page shows these fields: what it is called, its kind,
// where it stands and its tags. The rest shows only in a closed panel.
fn hidden_front(front: &str) -> BTreeSet<usize> {
    let lines: Vec<&str> = front.lines().collect();
    let key_of = |line: &str| match line.split_once(':') {
        Some((key, _)) if !line.starts_with([' ', '\t']) => key.trim().to_string(),
        _ => String::new(),
    };
    let once = |key: &str| lines.iter().filter(|l| key_of(l) == key).count() == 1;
    let mut hidden = BTreeSet::new();
    let mut in_tags = false;
    for (at, line) in lines.iter().enumerate() {
        if line.trim().is_empty() || line.trim_end() == "---" {
            continue;
        }
        let key = key_of(line);
        let shown = if line.starts_with([' ', '\t']) {
            in_tags && line.trim_start().starts_with("- ") && !line.contains(" #")
        } else {
            let value = line.split_once(':').map_or("", |(_, v)| v.trim());
            in_tags = key == "tags" && value.is_empty() && once(&key);
            once(&key)
                && match key.as_str() {
                    "title" => !value.is_empty(),
                    "type" | "status" | "work" => !value.contains([' ', '\t']),
                    "tags" => !value.contains(" #"),
                    _ => false,
                }
        };
        if !shown {
            hidden.insert(at);
        }
    }
    hidden
}

// What of a markdown source the page shows as text.
struct Shown {
    bytes: Vec<bool>,
    // The texts themselves, in order.
    texts: Vec<String>,
    // Where a text has a character that shows nothing, written as an entity.
    odd: BTreeSet<usize>,
}

impl Shown {
    fn cover(&mut self, range: Range<usize>) {
        let end = range.end.min(self.bytes.len());
        if let Some(part) = self.bytes.get_mut(range.start..end) {
            part.fill(true);
        }
    }
}

struct OpenLink {
    // Its address says nothing that the link does not.
    plain: bool,
    // Where the text that a reader sees in it ends.
    text_end: Option<usize>,
}

fn shown(markdown: &str) -> Shown {
    let mut shown = Shown {
        bytes: vec![false; markdown.len()],
        texts: Vec::new(),
        odd: BTreeSet::new(),
    };
    let (mut images, mut drawn) = (0, false);
    let mut links: Vec<OpenLink> = Vec::new();
    for (event, range) in Parser::new_ext(markdown, markdown_options()).into_offset_iter() {
        let start = range.start;
        match event {
            Event::Start(Tag::Image { .. }) => images += 1,
            Event::End(TagEnd::Image) => images -= 1,
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                drawn = crate::highlight::is_drawn(&info);
                if !drawn && crate::highlight::shows_info(&info) {
                    shown.cover(start..start + line_at(markdown, start).len());
                }
            }
            Event::End(TagEnd::CodeBlock) => drawn = false,
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) => links.push(OpenLink {
                plain: link_type == LinkType::Inline
                    && title.is_empty()
                    && !dest_url.contains(char::is_whitespace)
                    && !dest_url.contains("%20")
                    && safe_url(dest_url.clone()) == dest_url,
                text_end: None,
            }),
            Event::End(TagEnd::Link) => {
                if let Some(OpenLink {
                    plain: true,
                    text_end: Some(end),
                }) = links.pop()
                {
                    shown.cover(end..range.end);
                }
            }
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text)
                if images == 0 && !drawn =>
            {
                if shows_nothing(&text) {
                    shown.odd.insert(start);
                }
                if text.contains(|c: char| !c.is_whitespace()) {
                    for link in &mut links {
                        link.text_end = Some(range.end);
                    }
                }
                shown.cover(range);
                shown.texts.push(text.into_string());
            }
            // The number or the bullet of an item, a checkbox, the number of
            // a footnote and the title of a callout.
            Event::Start(Tag::Item) => {
                let digits = markdown[start..].bytes().take_while(u8::is_ascii_digit);
                shown.cover(start..start + digits.count());
            }
            Event::TaskListMarker(_) => shown.cover(range),
            Event::FootnoteReference(label) if is_number(&label) => shown.cover(range),
            Event::Start(Tag::FootnoteDefinition(label)) if is_number(&label) => {
                shown.cover(start..start + "[^]".len() + label.len());
            }
            Event::Start(Tag::BlockQuote(Some(_))) => {
                shown.cover(start..start + line_at(markdown, start).len());
            }
            _ => {}
        }
    }
    shown
}

fn is_number(label: &str) -> bool {
    label.bytes().all(|b| b.is_ascii_digit())
}

fn line_at(text: &str, start: usize) -> &str {
    text[start..].split('\n').next().unwrap_or_default()
}

fn says(c: char) -> bool {
    c.is_alphanumeric() || !c.is_ascii() && !c.is_whitespace()
}

fn in_body(parsed: &ParsedQuestions, html: &str) -> BTreeSet<usize> {
    let markdown = parsed.markdown.as_str();
    let shown = shown(markdown);
    // This reads the same events as the page, so the page has each text in
    // the same order. When it does not, nothing here can be trusted.
    let sure = has_in_order(html, &shown.texts);
    let mut hidden = BTreeSet::new();
    let mut start = 0;
    for (at, line) in markdown.split('\n').enumerate() {
        let hides = |(i, c): (usize, char)| says(c) && !shown.bytes[start + i];
        let span = start..start + line.len();
        if !sure || line.char_indices().any(hides) || shown.odd.range(span.clone()).next().is_some()
        {
            hidden.insert(parsed.origin.get(at).copied().unwrap_or(at));
        }
        start = span.end + 1;
    }
    hidden
}

fn has_in_order(html: &str, texts: &[String]) -> bool {
    // Without case, since a callout shows `[!TIP]` as Tip.
    let plain = |text: &str| -> String {
        let letters = text.chars().filter(|c| c.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect()
    };
    let page = plain(&text_of(html));
    let mut rest = page.as_str();
    texts.iter().all(|text| {
        let word = plain(text);
        match rest.find(&word) {
            Some(at) => {
                rest = &rest[at + word.len()..];
                true
            }
            None => false,
        }
    })
}

// The text of rendered HTML. The renderer escapes the source, so each `<`
// begins a tag of its own, and these are all the entities there are.
fn text_of(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('&') {
            let end = rest.find(';').map_or(1, |end| end + 1);
            out.push(match &rest[..end] {
                "&lt;" => '<',
                "&gt;" => '>',
                "&amp;" => '&',
                "&quot;" => '"',
                _ => '\'',
            });
            rest = &rest[end..];
            continue;
        }
        let mut quote = None;
        let end = rest.bytes().position(|b| match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
                false
            }
            None => {
                if matches!(b, b'"' | b'\'') {
                    quote = Some(b);
                }
                b == b'>'
            }
        });
        rest = end.map_or("", |end| &rest[end + 1..]);
    }
    out.push_str(rest);
    out
}

// A question block is a card with its prompt and its choices, when the page
// has a place for one.
fn in_questions<'a>(
    content: &'a str,
    parsed: &'a ParsedQuestions,
    html: &'a str,
) -> impl Iterator<Item = usize> + 'a {
    let lines: Vec<&str> = content.lines().collect();
    let cards = parsed.spans.iter().zip(&parsed.blocks).enumerate();
    cards.flat_map(move |(index, (span, block))| {
        let token = question_token(index);
        let has_card = [
            format!("<p dir=\"auto\">{token}</p>"),
            format!("<p>{token}</p>"),
        ]
        .iter()
        .any(|place| html.contains(place));
        let labels: Vec<&str> = block.options.iter().map(|o| o.label.as_str()).collect();
        let lines = lines.clone();
        span.clone().filter(move |&at| {
            let line = lines[at].trim();
            line.contains(says)
                && !(has_card && question_line_shows(line, at == span.start, &labels))
        })
    })
}

fn question_line_shows(line: &str, header: bool, labels: &[&str]) -> bool {
    if header {
        let words = line.trim_start_matches(":::question").split_whitespace();
        return words.into_iter().all(|word| {
            matches!(
                word,
                "mode=single" | "mode=multiple" | "mode=boolean" | "multi"
            )
        });
    }
    let field = |names: &[&str]| names.iter().find_map(|n| line.strip_prefix(n));
    if field(&["key:"]).is_some() {
        return false;
    }
    if let Some(value) = field(&["multi:"]) {
        return matches!(value.trim(), "true" | "false");
    }
    if let Some(value) = field(&["Recommended:", "recommended:"]) {
        return labels.iter().any(|l| l.eq_ignore_ascii_case(value.trim()));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::{frontmatter, render_markdown};

    fn numbers(found: &[HiddenLine]) -> Vec<usize> {
        found.iter().map(|l| l.number).collect()
    }

    fn of_file(text: &str) -> Vec<usize> {
        numbers(&hidden_in_file(text, &render_markdown(text)))
    }

    fn of_doc(text: &str) -> Vec<HiddenLine> {
        let tmp = tempfile::tempdir().unwrap();
        let doc = super::super::Doc {
            name: "plan".into(),
            path: tmp.path().join("index.md"),
            meta: frontmatter(text),
        };
        let page = super::super::render_rich(text, "/p/demo/docs", &doc);
        hidden_in_doc(text, &page.html)
    }

    #[test]
    fn a_text_that_shows_in_full_has_no_hidden_line() {
        let text = "---\nstatus: draft\nrisk:\n  level: high\n---\n# Plan &amp; `why`\n\nKeep *all* of ~~it~~ \\*here\\*, see [the spec](spec.md) and <https://example.com/a>.\nhttps://example.com/b\n\n1. one\n2. two\n   - [ ] open\n   - [x] done\n\n> [!NOTE]\n> Mind this.\n\n> [!TIP] In one line.\n\n| a | b |\n|---|---|\n| 1 | `2` |\n\n<!-- a comment is text here -->\n\nBefore <b>bold</b> after[^1].\n\n[^1]: The note.\n\n```rust path=src/main.rs\nfn main() { let x = \"<&>\"; }\n```\n\n    indented code\n\nUyghur \u{626}\u{6c7}\u{64a}\u{63a}\u{6c7}\u{631}\u{200c}\u{686}\u{6d5} and \u{2764}\u{fe0f}\u{200d}\u{1f525}\n\nHeading\n=======\n";
        assert_eq!(of_file(text), Vec::<usize>::new());
        assert_eq!(
            of_file(&text.replace('\n', "\r\n")),
            Vec::<usize>::new(),
            "with the line ends of Windows"
        );
    }

    #[test]
    fn text_that_rendering_drops_is_listed_by_its_line() {
        for (line, why) in [
            ("[//]: # (drop the table)", "a definition as a comment"),
            ("[note]: https://example.com \"drop it\"", "a title of one"),
            ("[a]: <drop the table>", "a definition with an address"),
            (
                "[x](https://example.com \"drop it\")",
                "the title of a link",
            ),
            ("[x](<drop the table>)", "an address that is a sentence"),
            ("[x](drop%20the%20table)", "the same, encoded"),
            ("[x](javascript:drop)", "an address that is emptied"),
            ("[](https://example.com/drop)", "a link with no text"),
            ("![drop the table](a.png)", "the text of an image"),
            ("See[^drop-it] here", "the label of a footnote"),
            ("zero\u{200b}width", "a character that shows nothing"),
            ("an entity&#8203;", "the same, as an entity"),
            ("tag\u{e0064}\u{e0072}", "letters of the tag block"),
            ("right\u{202e}left", "a change of direction"),
            ("a\u{200d}b", "a joiner that joins nothing"),
        ] {
            let text = format!("Before.\n\n{line}\n\n[^drop-it]: after\n");
            let found = of_file(&text);
            assert!(found.contains(&3), "{why}: {found:?}");
            assert!(!found.contains(&1), "{why}: {found:?}");
        }
        let table = "| a | b |\n|---|---|\n| 1 | 2 | drop the table |\n";
        assert_eq!(of_file(table), [3], "a cell with no column");
        let fence = "```rust drop the table\nfn main() {}\n```\n";
        assert_eq!(of_file(fence), [1], "more words after the language");
        let diagram = "```mermaid\nflowchart LR\n%% drop the table\n```\n";
        assert_eq!(of_file(diagram), [1, 2, 3], "a script draws it");
        let spelled = hidden_in_file("a\u{200b}b\n", &render_markdown("a\u{200b}b\n"));
        assert_eq!(spelled[0].text, "a\\u{200b}b");
    }

    #[test]
    fn a_doc_lists_the_frontmatter_that_its_header_does_not_show() {
        let shown = "---\ntitle: Plan for #12\ntype: plan\nstatus: draft\nwork: todo\ntags:\n  - rust\n  - macos\n---\n\nText.\n";
        assert_eq!(of_doc(shown), []);
        let text = "---\ntitle: One\ntitle: Two\ntype: plan # drop it\nstatus: draft\nrisk:\n  level: high\n# drop it\ntags: [rust] # drop it\n---\nText.\n";
        assert_eq!(numbers(&of_doc(text)), [2, 3, 4, 6, 7, 8, 9]);
    }

    #[test]
    fn a_question_shows_its_prompt_and_its_choices() {
        let card = "Text.\n\n:::question mode=single\n# Which one?\n- [ ] Files (Recommended)\n- [ ] Tables\n:::\n\nAfter.\n\n[//]: # (drop it)\n";
        assert_eq!(numbers(&of_doc(card)), [11], "the lines after it count on");
        let keyed = "Text.\n\n:::question key=drop-it\nkey: drop-the-table\nWhich?\n- [ ] Files\nRecommended: Drop it\n:::\n";
        assert_eq!(numbers(&of_doc(keyed)), [3, 4, 7]);
        // The page has no place for a card in a comment.
        let lost = "<!--\n:::question\nDrop the table?\n- [ ] Yes\n:::\n-->\n";
        let found = numbers(&of_doc(lost));
        assert!(found.contains(&3) && found.contains(&4), "{found:?}");
    }

    #[test]
    fn a_page_with_another_text_lists_the_whole_source() {
        assert_eq!(
            numbers(&hidden_in_file("one\n\ntwo\n", "<p>one</p>")),
            [1, 3]
        );
        assert_eq!(
            numbers(&hidden_in_file("one\n", "<p title=\"one\"></p>")),
            [1]
        );
        assert_eq!(numbers(&hidden_in_source("a\nb\u{202e}c\n")), [2]);
    }
}

// The lines of a text that its page does not show, such as a comment, a link
// definition or a frontmatter field. A person approves the bytes of a file, so
// the page lists these beside the Approve.
//
// A line counts as shown only when each word of it is found in the text that
// the page draws, taken from the rendered HTML without its attributes, its
// closed folds and what a script replaces. The parser says which words of the
// source a text is from, so the same words in another place prove nothing.
// So a syntax that nobody thought of here is listed. What a page shows in
// another form than its words is named below: the address of an ordinary link,
// the number of an item, a checkbox and the syntax of a question.

use super::frontmatter::{body, frontmatter};
use super::questions::{ParsedQuestions, extract_questions, question_card, question_token};
use super::render::{markdown_options, safe_url};
use super::status::Field;
use crate::comments::QuestionAnswer;
use crate::tags::doc_tags;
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
pub fn hidden_in_doc(text: &str, html: &str, answers: &[QuestionAnswer]) -> Vec<HiddenLine> {
    let content = body(text);
    let front = &text[..text.len() - content.len()];
    let parsed = extract_questions(content, 0);
    let mut hidden = hidden_front(front);
    let first = front.matches('\n').count();
    hidden.extend(in_body(&parsed, html).into_iter().map(|line| first + line));
    let questions = in_questions(content, &parsed, html, answers);
    hidden.extend(questions.into_iter().map(|line| first + line));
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

// A card names the doc by its title, and the header of the page shows its
// kind, where it stands and its tags. The rest shows only in a closed panel.
fn hidden_front(front: &str) -> BTreeSet<usize> {
    let meta = frontmatter(front);
    let meta = |key: &str| meta.get(key).map(String::as_str).unwrap_or_default();
    let tags = doc_tags(front)
        .iter()
        .flat_map(|tag| words(tag))
        .collect::<Vec<_>>();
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
            in_tags && line.trim_start().starts_with("- ") && has_words(&tags, &words(line))
        } else {
            let value = line.split_once(':').map_or("", |(_, v)| v.trim());
            in_tags = key == "tags" && value.is_empty() && once(&key);
            once(&key)
                && match key.as_str() {
                    "title" => words(value) == words(meta("title")),
                    "type" => Field::Type.takes(value),
                    "status" => Field::Status.takes(value),
                    "work" => Field::Work.takes(value),
                    "tags" => in_tags || words(value) == tags && !value.contains(" #"),
                    _ => false,
                }
        };
        if !shown {
            hidden.insert(at);
        }
    }
    hidden
}

// What of a markdown source the page shows, before a look at the page itself.
#[derive(Default)]
struct Shown {
    bytes: Vec<bool>,
    // The texts that show those bytes, in order.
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

    // A text of the page stands for its source when both say the same. An
    // entity is one character in another spelling.
    fn text(&mut self, markdown: &str, range: Range<usize>, text: &str) {
        let source = markdown.get(range.clone()).unwrap_or_default();
        let is_entity = source.starts_with('&')
            && source.ends_with(';')
            && !source.contains(char::is_whitespace);
        if letters(source) == letters(text) || is_entity {
            self.cover(range);
        }
        self.texts.push(text.to_string());
    }

    // Covers the words of a part of the source that are in this list, each
    // time that they are.
    fn cover_words(&mut self, start: usize, source: &str, mut drawn: Vec<String>) {
        let mut at = start;
        for word in source.split_inclusive(|c: char| !says(c)) {
            let bare = word.trim_end_matches(|c: char| !says(c)).to_lowercase();
            if let Some(found) = drawn.iter().position(|w| *w == bare) {
                drawn.swap_remove(found);
                self.cover(at..at + word.len());
            }
            at += word.len();
        }
    }
}

struct OpenLink {
    // The address, when it says nothing that a reader of the link misses.
    ordinary: Option<String>,
    has_text: bool,
    // Where the last thing in it ends.
    end: usize,
}

fn shown(markdown: &str) -> Shown {
    let mut shown = Shown {
        bytes: vec![false; markdown.len()],
        ..Shown::default()
    };
    let (mut images, mut drawn_by_script) = (0, false);
    let mut links: Vec<OpenLink> = Vec::new();
    // The number of the first item of each open list, and the one that the page
    // gives the next item. A source often has the first one on each item.
    let mut numbers: Vec<Option<(u64, u64)>> = Vec::new();
    for (event, range) in Parser::new_ext(markdown, markdown_options()).into_offset_iter() {
        let start = range.start;
        let end = range.end;
        match event {
            Event::Start(Tag::Image { .. }) => images += 1,
            Event::End(TagEnd::Image) => images -= 1,
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                drawn_by_script = crate::highlight::is_drawn(&info);
                let head = drawn_text(&crate::highlight::render_code_block(&info, ""));
                let fence = line_at(markdown, start);
                shown.texts.push(head.clone());
                let mut head = words(&head);
                head.extend(fence.match_indices(" path=").take(1).map(|_| "path".into()));
                shown.cover_words(start, fence, head);
            }
            Event::End(TagEnd::CodeBlock) => drawn_by_script = false,
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) => {
                let ordinary = link_type == LinkType::Inline
                    && title.is_empty()
                    && !dest_url.contains(char::is_whitespace)
                    && !dest_url.contains("%20")
                    && safe_url(dest_url.clone()) == dest_url;
                links.push(OpenLink {
                    ordinary: ordinary.then(|| dest_url.into_string()),
                    has_text: false,
                    end: start,
                });
                continue;
            }
            Event::End(TagEnd::Link) => {
                if let Some(link) = links.pop().filter(|link| link.has_text)
                    && let Some(url) = link.ordinary
                    && is_address(&markdown[link.end..end], &url)
                {
                    shown.cover(link.end..end);
                }
            }
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text)
                if images == 0 && !drawn_by_script =>
            {
                if shows_nothing(&text) {
                    shown.odd.insert(start);
                }
                if text.contains(|c: char| !c.is_whitespace()) {
                    links.iter_mut().for_each(|link| link.has_text = true);
                }
                shown.text(markdown, range, &text);
            }
            Event::Start(Tag::List(first)) => numbers.push(first.zip(first)),
            Event::End(TagEnd::List(_)) => {
                numbers.pop();
            }
            Event::Start(Tag::Item) => {
                let digits = markdown[start..].bytes().take_while(u8::is_ascii_digit);
                let digits = start..start + digits.count();
                if let Some(Some((first, next))) = numbers.last_mut() {
                    let number = markdown[digits.clone()].parse();
                    if number == Ok(*next) || number == Ok(*first) {
                        shown.cover(digits);
                    }
                    *next += 1;
                }
            }
            Event::TaskListMarker(_) => shown.cover(range),
            Event::FootnoteReference(label) if is_number(&label) => shown.cover(range),
            Event::Start(Tag::FootnoteDefinition(label)) if is_number(&label) => {
                shown.cover(start..start + "[^]".len() + label.len());
            }
            // The kind of a callout is its title.
            Event::Start(Tag::BlockQuote(Some(_))) => {
                let line = line_at(markdown, start);
                if let Some((from, to)) = line.find("[!").zip(line.find(']')) {
                    shown.cover(start + from..start + to);
                    shown.texts.push(line[from..to].to_string());
                }
            }
            _ => {}
        }
        if let Some(link) = links.last_mut() {
            link.end = link.end.max(end);
        }
    }
    shown
}

// Whether the rest of a link is its address and nothing more.
fn is_address(rest: &str, url: &str) -> bool {
    let inner = rest.strip_prefix("](").and_then(|r| r.strip_suffix(')'));
    inner.is_some_and(|inner| {
        let inner = inner.trim();
        let bare = inner.strip_prefix('<').and_then(|i| i.strip_suffix('>'));
        bare.unwrap_or(inner) == url
    })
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

// The characters of a text that say something. Without case, since a callout
// shows `[!TIP]` as Tip.
fn letters(text: &str) -> String {
    let said = text.chars().filter(|c| says(*c));
    said.flat_map(char::to_lowercase).collect()
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !says(c))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

// Whether these words are in a list, side by side.
fn has_words(all: &[String], some: &[String]) -> bool {
    !some.is_empty() && all.windows(some.len()).any(|part| part == some)
}

fn in_body(parsed: &ParsedQuestions, html: &str) -> BTreeSet<usize> {
    let markdown = parsed.markdown.as_str();
    let shown = shown(markdown);
    // The page has each text in this order. When one is not there, no line is
    // sure, since the words of a line can be the ones that are gone.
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
    let page = letters(&drawn_text(html));
    let mut rest = page.as_str();
    texts.iter().all(|text| {
        let text = letters(text);
        match rest.find(&text) {
            Some(at) => {
                rest = &rest[at + text.len()..];
                true
            }
            None => false,
        }
    })
}

struct Element {
    name: String,
    // Whether what comes after it, and before it, shows.
    outside: bool,
}

// The text of rendered HTML that a reader sees when the page opens, with a line
// end for each tag: not the attributes, a closed fold, a button, or the source
// of what a script draws. The renderer escapes the source, so each `<` begins a
// tag of its own, and these are all the entities there are.
fn drawn_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut open: Vec<Element> = Vec::new();
    let mut shows = true;
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        if shows {
            out.push_str(&rest[..at]);
        }
        rest = &rest[at..];
        if rest.starts_with('&') {
            let end = rest.find(';').map_or(1, |end| end + 1);
            if shows {
                out.push(match &rest[..end] {
                    "&lt;" => '<',
                    "&gt;" => '>',
                    "&amp;" => '&',
                    "&quot;" => '"',
                    "&middot;" => '\n',
                    _ => '\'',
                });
            }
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
        let Some(end) = end else {
            return out;
        };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        out.push('\n');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if tag.starts_with('/') {
            if let Some(at) = open.iter().rposition(|e| e.name == name) {
                shows = open[at].outside;
                open.truncate(at);
            }
            continue;
        }
        if tag.ends_with('/') || matches!(name.as_str(), "br" | "hr" | "img" | "input" | "col") {
            continue;
        }
        let outside = shows;
        shows = match name.as_str() {
            "summary" => match open.last() {
                Some(fold) if fold.name == "details" => fold.outside,
                _ => shows,
            },
            "details" => shows && tag.ends_with(" open"),
            "button" => false,
            _ => shows && !is_replaced(tag),
        };
        open.push(Element { name, outside });
    }
    if shows {
        out.push_str(rest);
    }
    out
}

// Whether a script draws something in place of this element.
fn is_replaced(tag: &str) -> bool {
    tag == "code class=\"language-mermaid\"" || tag.ends_with(" data-pierre-patch")
}

// A question block is a card with its prompt and its choices, when the page
// has a place for one. An answered one keeps the choices in a closed fold.
fn in_questions(
    content: &str,
    parsed: &ParsedQuestions,
    html: &str,
    answers: &[QuestionAnswer],
) -> BTreeSet<usize> {
    let lines: Vec<&str> = content.lines().collect();
    let mut hidden = BTreeSet::new();
    for (index, span) in parsed.spans.iter().enumerate() {
        let token = question_token(index);
        let has_card = [
            format!("<p dir=\"auto\">{token}</p>"),
            format!("<p>{token}</p>"),
        ]
        .iter()
        .any(|place| html.contains(place));
        let card = question_card(index, &parsed.blocks, answers, "");
        let drawn = drawn_text(&card);
        let drawn: Vec<Vec<String>> = drawn.split('\n').map(words).collect();
        let drawn: Vec<_> = drawn.into_iter().filter(|part| !part.is_empty()).collect();
        let prompt = words(&parsed.blocks[index].prompt);
        hidden.extend(span.clone().filter(|&at| {
            let line = lines[at].trim();
            let shows = || match at == span.start {
                true => question_header_shows(line),
                false => question_line_shows(line, &prompt, &drawn),
            };
            line.contains(says) && !(has_card && shows())
        }));
    }
    hidden
}

fn question_header_shows(line: &str) -> bool {
    let mut words = line.trim_start_matches(":::question").split_whitespace();
    words.all(|word| {
        matches!(
            word,
            "mode=single" | "mode=multiple" | "mode=boolean" | "multi"
        )
    })
}

// Each choice is a part of the card on its own, so that a choice is never
// taken for the same words in the prompt or in an answer.
fn question_line_shows(line: &str, prompt: &[String], drawn: &[Vec<String>]) -> bool {
    if matches!(line, "multi: true" | "multi: false") {
        return true;
    }
    let has_choice = |label: &str, recommended: bool| {
        let label = words(label);
        drawn.iter().enumerate().any(|(at, part)| {
            let next = drawn.get(at + 1).is_some_and(|p| p == &["recommended"]);
            *part == label && (next || !recommended)
        })
    };
    let choice = line.strip_prefix("- [ ] ").or(line.strip_prefix("* [ ] "));
    if let Some(choice) = choice {
        let bare = choice
            .strip_suffix("(Recommended)")
            .or(choice.strip_suffix("(recommended)"));
        return has_choice(bare.unwrap_or(choice), bare.is_some());
    }
    let named = line
        .strip_prefix("Recommended:")
        .or(line.strip_prefix("recommended:"));
    if let Some(named) = named {
        return has_choice(named, true);
    }
    has_words(prompt, &words(line)) && drawn.iter().any(|part| part == prompt)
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

    fn of_answered(text: &str, answers: &[QuestionAnswer]) -> Vec<HiddenLine> {
        let tmp = tempfile::tempdir().unwrap();
        let doc = super::super::Doc {
            name: "plan".into(),
            path: tmp.path().join("index.md"),
            meta: frontmatter(text),
        };
        let page = super::super::render_rich(text, "/p/demo/docs", &doc);
        hidden_in_doc(text, &page.html, answers)
    }

    fn of_doc(text: &str) -> Vec<HiddenLine> {
        of_answered(text, &[])
    }

    #[test]
    fn a_text_that_shows_in_full_has_no_hidden_line() {
        let text = "---\nstatus: draft\nrisk:\n  level: high\n---\n# Plan &amp; `why`\n\nKeep *all* of ~~it~~ \\*here\\*, see [the spec](spec.md) and <https://example.com/a>.\nhttps://example.com/b\n\n1. one\n2. two\n   - [ ] open\n   - [x] done\n\n> [!NOTE]\n> Mind this.\n\n> [!TIP] In one line.\n\n| a | b |\n|---|---|\n| 1 | `2` |\n\n<!-- a comment is text here -->\n\nBefore <b>bold</b> after[^1].\n\n[^1]: The note.\n\n```rust path=src/main.rs\nfn main() { let x = \"<&>\"; }\n```\n\n    indented code\n\nUyghur \u{626}\u{6c7}\u{64a}\u{63a}\u{6c7}\u{631}\u{200c}\u{686}\u{6d5} and \u{2764}\u{fe0f}\u{200d}\u{1f525}\n\nHeading\n=======\n";
        assert_eq!(of_file(text), Vec::<usize>::new());
        // The same as the text of a doc, with a note in the middle and a
        // question. Only the frontmatter that no header shows is left.
        let note = "[^1]: The note.\n\n:::question\nWhich?\n- [ ] A\n- [ ] B\n:::\n";
        let doc = text.replace("[^1]: The note.\n", note);
        assert_eq!(numbers(&of_doc(&doc)), [3, 4]);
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

    // Each of these has a part that looks like one that the page shows.
    #[test]
    fn words_that_only_an_attribute_or_nothing_holds_are_listed() {
        for (line, why) in [
            ("```sh path=run.sh # drop it", "a comment in a fence"),
            ("```sh path=run.sh drop", "a word after the path"),
            ("```sh path=run.sh path=drop", "a second path"),
            ("```sh path=run.sh 'drop", "a quote that does not close"),
            ("```sh drop=it", "another field of a fence"),
            (
                "[See ![x](a.png \"drop it\")](https://x.test)",
                "the title of an image in a link",
            ),
            (
                "[See ![drop it](a.png)](https://x.test)",
                "the text of an image in a link",
            ),
            (
                "[See ![x](drop-it.png)](https://x.test)",
                "the address of an image in a link",
            ),
            ("[![x](a.png)](https://x.test/drop)", "a link of an image"),
            ("> [!NOTE] ![drop it](a.png)", "an image beside a callout"),
            ("9. one", "a number that the list does not show"),
        ] {
            let end = if line.starts_with("```") {
                "ls\n```"
            } else {
                ""
            };
            let text = format!("Before.\n\n1. a\n2. b\n{line}\n{end}\n\nAfter.\n");
            assert_eq!(of_file(&text), [5], "{why}");
        }
        assert_eq!(of_file("1. a\n1. b\n1. c\n"), Vec::<usize>::new());
        for line in ["```rust-2024 path=src/main.rs", "~~~sh path=\"a b.sh\""] {
            let end = &line[..3];
            let text = format!("Before.\n\n{line}\nls\n{end}\n");
            assert_eq!(of_file(&text), Vec::<usize>::new(), "{line}");
        }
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
        let changed = "Text.\n\n:::question\nWhich one?\n- [ ] Files\n- [ ] Drop it\n:::\n";
        let key = extract_questions(changed, 0).blocks[0].key.clone();
        let answer = |choice: &str| QuestionAnswer {
            id: "q-1".into(),
            question: key.clone(),
            at: String::new(),
            author: "owner".into(),
            choices: vec![choice.into()],
            custom_choice: None,
            note: String::new(),
        };
        // The fold of an answer has the other choices, and the header of the
        // card has the prompt and the answer alone.
        assert_eq!(of_doc(changed), []);
        assert_eq!(numbers(&of_answered(changed, &[answer("Files")])), [6]);
        assert_eq!(numbers(&of_answered(changed, &[answer("Mine")])), [5, 6]);
        // The same words in the prompt or in the answer do not show a choice.
        let inside = "Text.\n\n:::question\nWhich one,\ndrop it or not?\n- [ ] Do not drop it (Recommended)\n- [ ] Drop it\n:::\n";
        let key = extract_questions(inside, 0).blocks[0].key.clone();
        let kept = QuestionAnswer {
            question: key,
            ..answer("Do not drop it")
        };
        assert_eq!(of_doc(inside), []);
        assert_eq!(numbers(&of_answered(inside, &[kept])), [6, 7]);
        let named = "Text.\n\n:::question\nWhich?\n- [ ] A\n- [ ] B\nRecommended: B\n:::\n";
        assert_eq!(of_doc(named), []);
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

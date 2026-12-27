use super::frontmatter::body;
use super::mail_questions::{MailAnswer, SHEET_TOKEN, card, sheet_html, take_sheet};
use super::questions::{QuestionBlock, extract_questions, question_token};
use super::{Doc, FILES, asset, check_part, slugify};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct RenderedDoc {
    pub html: String,
    pub headings: Vec<Heading>,
    pub questions: Vec<QuestionBlock>,
}

pub fn render(markdown: &str, docs_url: &str, doc: &Doc) -> String {
    render_rich(markdown, docs_url, doc).html
}

// Renders a single already-stripped markdown block for diff views without
// replacing `:::question` blocks with placeholder tokens.
pub fn render_diff_block(block: &str, docs_url: &str, doc: &Doc) -> String {
    render_body(block, Links::Doc(docs_url, doc), false).html
}

// Renders Markdown that is not a doc, such as a file of a skill in the
// skill editor's preview: the same Markdown as a doc page, with raw HTML
// shown as text and unsafe links emptied. A relative link stays as written,
// for the page to resolve, and a relative image shows no picture, since
// nothing on the server answers for it. The frontmatter is left out.
pub fn render_markdown(markdown: &str) -> String {
    render_body(body(markdown), Links::AsWritten, false).html
}

// The first blocks of a text, for a page that shows what a doc or a mail is
// about beside a link to it: some `room` of letters, and whether more comes.
// Nothing in it can be pressed or loads anything, a heading is a bold line,
// and the title and the questions are left out, since the page has them.
pub fn render_start(markdown: &str, room: usize) -> (String, bool) {
    use pulldown_cmark::{CowStr, Event, HeadingLevel, Parser, Tag, TagEnd};
    let questions = extract_questions(markdown, 0);
    let mut text = questions.markdown;
    for i in 0..questions.blocks.len() {
        text = text.replace(&question_token(i), "");
    }
    let mut out: Vec<Event> = Vec::new();
    let mut open: Vec<TagEnd> = Vec::new();
    let (mut length, mut title, mut more) = (0, false, false);
    for event in Parser::new_ext(&text, markdown_options()) {
        let block_ends = matches!(event, Event::End(_)) && open.len() <= 1;
        match event {
            Event::Start(Tag::Heading { level, .. })
                if level == HeadingLevel::H1 && length == 0 =>
            {
                title = true;
            }
            Event::End(TagEnd::Heading(_)) if title => title = false,
            _ if title => {}
            _ if length >= 2 * room => {
                more = true;
                break;
            }
            Event::Start(Tag::Heading { .. }) => {
                out.extend([Event::Start(Tag::Paragraph), Event::Start(Tag::Strong)]);
                open.extend([TagEnd::Paragraph, TagEnd::Strong]);
            }
            Event::End(TagEnd::Heading(_)) => {
                out.extend([Event::End(TagEnd::Strong), Event::End(TagEnd::Paragraph)]);
                open.truncate(open.len() - 2);
            }
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::HtmlBlock)
            | Event::End(TagEnd::Link | TagEnd::Image | TagEnd::HtmlBlock) => {}
            Event::Html(raw) | Event::InlineHtml(raw) => {
                length += raw.len();
                out.push(Event::Text(raw));
            }
            Event::Text(words) => {
                length += words.len();
                out.push(Event::Text(words));
            }
            Event::Code(words) => {
                length += words.len();
                out.push(Event::Code(words));
            }
            // The number of a footnote leads nowhere here.
            Event::FootnoteReference(_) => {}
            Event::Start(tag) => {
                open.push(tag.to_end());
                out.push(Event::Start(tag));
            }
            Event::End(tag) => {
                open.pop();
                out.push(Event::End(tag));
            }
            other => out.push(other),
        }
        if more || (block_ends && open.is_empty() && length >= room) {
            more = true;
            break;
        }
    }
    if !open.is_empty() {
        out.push(Event::Text(CowStr::Borrowed(" …")));
    }
    out.extend(open.into_iter().rev().map(Event::End));
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, out.into_iter());
    (html, more)
}

// Renders the body of a mail message: the same Markdown as a doc, with raw
// HTML shown as text and unsafe links emptied. A mail has no frontmatter, so
// a body that starts with `---` keeps it. An image the server serves, at a
// path such as `/p/demo/docs/plan/files/flow.png`, shows. An image on
// another site stays a button with its alt text and host, for the reader to
// load: a picture fetched on open would tell that site who read the mail
// and when. Its headings' ids start with `prefix`, so two messages on one
// page never share one.
pub fn render_mail(markdown: &str, prefix: &str) -> String {
    render_mail_questions(markdown, prefix, None, &[])
}

// A mail body with its `:::question` blocks as cards. With `form`, the id
// of the form that sends the answers, the reader can pick; `prior` are the
// reader's last answers, picked again. An answers block in a reply shows
// as a list of each question and its answer.
pub fn render_mail_questions(
    markdown: &str,
    prefix: &str,
    form: Option<&str>,
    prior: &[MailAnswer],
) -> String {
    let (markdown, sheet) = take_sheet(markdown);
    let rendered = render_body(&markdown, Links::Mail, true);
    let mut html = rendered.html;
    for level in 1..=6 {
        let open = format!("<h{level} id=\"");
        html = html.replace(&open, &format!("{open}{prefix}-"));
    }
    let swap = |html: &mut String, token: &str, with: &str| {
        for wrap in [
            format!("<p dir=\"auto\">{token}</p>"),
            format!("<p>{token}</p>"),
        ] {
            if html.contains(&wrap) {
                *html = html.replacen(&wrap, with, 1);
                return;
            }
        }
    };
    let total = rendered.questions.len();
    for (i, q) in rendered.questions.iter().enumerate() {
        let mine = prior.iter().find(|a| a.question == q.key);
        swap(
            &mut html,
            &question_token(i),
            &card(q, i, total, form, mine),
        );
    }
    if let Some(sheet) = sheet {
        swap(&mut html, SHEET_TOKEN, &sheet_html(&sheet));
    }
    html
}

// Where the links of rendered Markdown lead.
#[derive(Clone, Copy)]
enum Links<'a> {
    // A doc's: relative links open the doc's files and the scope's docs.
    Doc(&'a str, &'a Doc),
    // As written: only unsafe schemes are emptied.
    AsWritten,
    // A mail's: links as written, images only from this server unless the
    // reader loads them.
    Mail,
}

fn callout_kind(first_line: &str) -> Option<(&'static str, &'static str, &str)> {
    let trimmed = first_line.trim_start();
    for (marker, cls, label) in [
        ("[!NOTE]", "note", "Note"),
        ("[!TIP]", "tip", "Tip"),
        ("[!IMPORTANT]", "important", "Important"),
        ("[!WARNING]", "warning", "Warning"),
        ("[!CAUTION]", "caution", "Caution"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            return Some((cls, label, rest.trim_start_matches([' ', '\n'])));
        }
    }
    None
}

// Raw HTML in a doc is shown as text, never run: a doc can quote web
// content, and the page must not execute it. `docs_url` is the web path of
// the doc's scope, such as `/p/myapp/docs`.
pub fn render_rich(markdown: &str, docs_url: &str, doc: &Doc) -> RenderedDoc {
    render_body(body(markdown), Links::Doc(docs_url, doc), true)
}

// A mermaid diagram in a doc: its number among the doc's diagrams, from 1,
// the doc's line its first line of code is on, and its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidBlock {
    pub number: usize,
    pub line: usize,
    pub code: String,
}

// The mermaid fences of a doc's text, read with the same Markdown options
// as the page that renders them, so a check sees the diagrams the web view
// draws.
pub fn mermaid_blocks(text: &str) -> Vec<MermaidBlock> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    let mut blocks = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for (event, range) in Parser::new_ext(text, markdown_options()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if info
                    .split_whitespace()
                    .next()
                    .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid")) =>
            {
                // The fence's own line, then the code's first.
                let line = text[..range.start].matches('\n').count() + 2;
                open = Some((line, String::new()));
            }
            Event::Text(t) => {
                if let Some((_, code)) = open.as_mut() {
                    code.push_str(&t);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((line, code)) = open.take() {
                    blocks.push(MermaidBlock {
                        number: blocks.len() + 1,
                        line,
                        code,
                    });
                }
            }
            _ => {}
        }
    }
    blocks
}

pub(super) fn markdown_options() -> pulldown_cmark::Options {
    use pulldown_cmark::Options;
    Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
}

fn gfm_callout_kind(kind: pulldown_cmark::BlockQuoteKind) -> (&'static str, &'static str) {
    use pulldown_cmark::BlockQuoteKind;
    match kind {
        BlockQuoteKind::Note => ("note", "Note"),
        BlockQuoteKind::Tip => ("tip", "Tip"),
        BlockQuoteKind::Important => ("important", "Important"),
        BlockQuoteKind::Warning => ("warning", "Warning"),
        BlockQuoteKind::Caution => ("caution", "Caution"),
    }
}

fn detect_inline_callout<'a>(
    slice: &[pulldown_cmark::Event<'a>],
) -> Option<(&'static str, &'static str, Vec<pulldown_cmark::Event<'a>>)> {
    use pulldown_cmark::{Event, Tag, TagEnd};
    if !matches!(slice.first(), Some(Event::Start(Tag::Paragraph))) {
        return None;
    }
    let mut lead = String::new();
    let mut idx = 1;
    while idx < slice.len() {
        if let Event::Text(t) = &slice[idx] {
            lead.push_str(t);
            idx += 1;
        } else {
            break;
        }
    }
    let (cls, label, rest) = callout_kind(&lead)?;
    let mut body_events = Vec::new();
    body_events.push(Event::Start(Tag::Paragraph));
    if !rest.is_empty() {
        body_events.push(Event::Text(rest.to_string().into()));
    }
    if idx < slice.len()
        && matches!(slice[idx], Event::SoftBreak | Event::HardBreak)
        && body_events.len() == 1
    {
        idx += 1;
    }
    if body_events.len() == 1 && matches!(slice.get(idx), Some(Event::End(TagEnd::Paragraph))) {
        body_events.clear();
        idx += 1;
    }
    body_events.extend(slice[idx..].iter().cloned());
    Some((cls, label, body_events))
}

const MAX_CALLOUT_DEPTH: usize = 16;

fn allocate_heading_id(base: &str, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn transform_events<'a>(
    raw_events: &[pulldown_cmark::Event<'a>],
    headings: &mut Vec<Heading>,
    used_heading_ids: &mut std::collections::HashSet<String>,
    depth: usize,
) -> Vec<pulldown_cmark::Event<'a>> {
    use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd, html};
    use pulldown_cmark_escape::escape_html;

    let mut final_events: Vec<Event<'a>> = Vec::with_capacity(raw_events.len());
    let mut i = 0;

    while i < raw_events.len() {
        match &raw_events[i] {
            Event::Start(Tag::Heading { level, .. }) => {
                let level_num = *level as u8;
                let mut inner = Vec::new();
                let mut plain = String::new();
                i += 1;
                while i < raw_events.len() {
                    if matches!(raw_events[i], Event::End(TagEnd::Heading(_))) {
                        i += 1;
                        break;
                    }
                    match &raw_events[i] {
                        Event::Text(t) | Event::Code(t) => plain.push_str(t),
                        Event::SoftBreak | Event::HardBreak => plain.push(' '),
                        _ => {}
                    }
                    inner.push(raw_events[i].clone());
                    i += 1;
                }
                let id = allocate_heading_id(&slugify(&plain), used_heading_ids);
                let mut inner_html = String::new();
                html::push_html(&mut inner_html, inner.into_iter());
                let mut open = String::new();
                open.push_str(&format!("<h{level_num} id=\""));
                let _ = escape_html(&mut open, &id);
                open.push_str("\" dir=\"auto\"");
                if has_arabic_script(&plain) {
                    open.push_str(" class=\"has-arabic\"");
                }
                open.push('>');
                open.push_str(&inner_html);
                open.push_str(&format!("</h{level_num}>\n"));
                headings.push(Heading {
                    level: level_num,
                    id,
                    text: plain.trim().to_string(),
                });
                final_events.push(Event::Html(open.into()));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let mut code = String::new();
                i += 1;
                while i < raw_events.len() {
                    if matches!(raw_events[i], Event::End(TagEnd::CodeBlock)) {
                        i += 1;
                        break;
                    }
                    if let Event::Text(t) = &raw_events[i] {
                        code.push_str(t);
                    }
                    i += 1;
                }
                let block_html = crate::highlight::render_code_block(&info, &code);
                final_events.push(Event::Html(block_html.into()));
            }
            Event::Start(Tag::BlockQuote(kind)) if depth < MAX_CALLOUT_DEPTH => {
                let mut bq_depth = 1;
                let mut end = i + 1;
                while end < raw_events.len() && bq_depth > 0 {
                    match raw_events[end] {
                        Event::Start(Tag::BlockQuote(_)) => bq_depth += 1,
                        Event::End(TagEnd::BlockQuote(_)) => bq_depth -= 1,
                        _ => {}
                    }
                    end += 1;
                }
                let slice = &raw_events[i + 1..end - 1];
                let detected = if let Some(kind) = kind {
                    let (cls, label) = gfm_callout_kind(*kind);
                    Some((cls, label, slice.to_vec()))
                } else {
                    detect_inline_callout(slice)
                };
                if let Some((cls, label, body_events)) = detected {
                    let transformed =
                        transform_events(&body_events, headings, used_heading_ids, depth + 1);
                    final_events.push(Event::Html(
                        format!(
                            "<div class=\"callout callout-{cls}\"><p class=\"callout-title\">{label}</p>"
                        )
                        .into(),
                    ));
                    final_events.extend(transformed);
                    final_events.push(Event::Html("</div>\n".into()));
                    i = end;
                } else {
                    final_events.push(raw_events[i].clone());
                    i += 1;
                }
            }
            _ => {
                final_events.push(raw_events[i].clone());
                i += 1;
            }
        }
    }

    final_events
}

fn render_body(markdown_body: &str, links: Links<'_>, parse_questions: bool) -> RenderedDoc {
    use pulldown_cmark::{Event, Parser, Tag, html};

    let (processed, questions) = if parse_questions {
        let parsed = extract_questions(markdown_body, 0);
        (parsed.markdown, parsed.blocks)
    } else {
        (markdown_body.to_string(), Vec::new())
    };
    let options = markdown_options();

    // Inside a mail's image from another site, which shows as a button.
    let mut held_image = false;
    let raw_events: Vec<Event<'_>> = Parser::new_ext(&processed, options)
        .map(|event| match event {
            Event::Start(Tag::Image { dest_url, .. })
                if matches!(links, Links::Mail) && is_external(&safe_url(dest_url.clone())) =>
            {
                held_image = true;
                Event::Html(held_image_button(&dest_url).into())
            }
            Event::End(pulldown_cmark::TagEnd::Image) if held_image => {
                held_image = false;
                Event::Html("</span></button>".into())
            }
            Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest_url = match links {
                    Links::Doc(docs_url, doc) => link(safe_url(dest_url), docs_url, doc),
                    Links::AsWritten | Links::Mail => safe_url(dest_url),
                };
                if is_external(&dest_url) {
                    Event::Html(external_link(&dest_url, &title).into())
                } else {
                    Event::Start(Tag::Link {
                        link_type,
                        dest_url,
                        title,
                        id,
                    })
                }
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => Event::Start(Tag::Image {
                link_type,
                dest_url: match links {
                    Links::Doc(docs_url, doc) => file_link(safe_url(dest_url), docs_url, doc),
                    Links::AsWritten => {
                        let url = safe_url(dest_url);
                        if is_external(&url) {
                            url
                        } else {
                            pulldown_cmark::CowStr::Borrowed("")
                        }
                    }
                    // Another site's image became a button above; only
                    // the server's own paths are left to show.
                    Links::Mail => {
                        let url = safe_url(dest_url);
                        if url.starts_with('/') && !url.starts_with("//") {
                            url
                        } else {
                            pulldown_cmark::CowStr::Borrowed("")
                        }
                    }
                },
                title,
                id,
            }),
            other => other,
        })
        .collect();

    let mut headings = Vec::new();
    let mut used_heading_ids = std::collections::HashSet::new();
    let final_events = transform_events(&raw_events, &mut headings, &mut used_heading_ids, 0);

    let mut out = String::new();
    html::push_html(&mut out, final_events.into_iter());
    RenderedDoc {
        html: add_dir_auto(&out),
        headings,
        questions,
    }
}

fn has_arabic_script(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x0600..=0x06FF
                | 0x0750..=0x077F
                | 0x0870..=0x08FF
                | 0xFB50..=0xFDFF
                | 0xFE70..=0xFEFF
        )
    })
}

fn is_bidi_block_tag(name: &str) -> bool {
    matches!(name, "p" | "li" | "th" | "td")
}

// Adds `dir="auto"` to rendered Markdown block tags so RTL scripts such as
// Uyghur align and flow right-to-left while LTR blocks stay left-to-right.
// User-authored HTML is escaped before this pass, so every `<...>` is a tag
// emitted by the Markdown renderer.
fn add_dir_auto(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() + html.len() / 8);
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(rel_lt) = html[pos..].find('<') else {
            out.push_str(&html[pos..]);
            break;
        };
        let lt = pos + rel_lt;
        out.push_str(&html[pos..lt]);

        let mut i = lt + 1;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => break,
                None => {}
            }
            i += 1;
        }
        if i >= bytes.len() {
            out.push_str(&html[lt..]);
            break;
        }
        let gt = i;
        let tag = &html[lt + 1..gt];
        let name_end = tag
            .bytes()
            .position(|b| !b.is_ascii_alphabetic())
            .unwrap_or(tag.len());
        let name = &tag[..name_end];
        let attrs = &tag[name_end..];
        let valid_boundary =
            attrs.is_empty() || attrs.starts_with(|c: char| c.is_ascii_whitespace() || c == '/');
        if valid_boundary
            && is_bidi_block_tag(name)
            && !attrs.contains("dir=")
            && !attrs.contains("class=\"callout-title\"")
        {
            out.push('<');
            out.push_str(name);
            if let Some(before_slash) = attrs.strip_suffix('/') {
                out.push_str(before_slash);
                out.push_str(" dir=\"auto\"/");
            } else {
                out.push_str(attrs);
                out.push_str(" dir=\"auto\"");
            }
            out.push('>');
        } else {
            out.push_str(&html[lt..=gt]);
        }
        pos = gt + 1;
    }
    out
}

fn is_external(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

// A mail's image from another site, as a button that loads it on a click.
// The alt text the parser writes next goes in its label, and the image's
// end closes it.
fn held_image_button(url: &str) -> String {
    use pulldown_cmark_escape::{escape_href, escape_html};
    let rest = url.trim().split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let mut out = String::from("<button type=\"button\" class=\"mail-img-off\" data-img-src=\"");
    let _ = escape_href(&mut out, url.trim());
    out.push_str("\" title=\"Load this image from ");
    let _ = escape_html(&mut out, host);
    out.push_str("\"><span class=\"mail-img-host\">Image from ");
    let _ = escape_html(&mut out, host);
    out.push_str("</span><span class=\"mail-img-alt\">");
    out
}

// The parser closes the link with its own `</a>`, so only the opening tag
// is written here, escaped as the parser escapes it.
fn external_link(url: &str, title: &str) -> String {
    use pulldown_cmark_escape::{escape_href, escape_html};
    let mut out = String::from("<a href=\"");
    let _ = escape_href(&mut out, url);
    if !title.is_empty() {
        out.push_str("\" title=\"");
        let _ = escape_html(&mut out, title);
    }
    out.push_str("\" target=\"_blank\" rel=\"noopener noreferrer\">");
    out
}

// A link may lead to http, https or mail, or stay relative. Any other
// scheme, such as `javascript:` or `data:`, becomes an empty link.
pub(super) fn safe_url(url: pulldown_cmark::CowStr<'_>) -> pulldown_cmark::CowStr<'_> {
    let lower = url.trim().to_ascii_lowercase();
    let scheme = lower
        .split_once(':')
        .map(|(s, _)| s)
        .filter(|s| !s.contains(['/', '?', '#']));
    match scheme {
        None | Some("http") | Some("https") | Some("mailto") => url,
        Some(_) => pulldown_cmark::CowStr::Borrowed("#"),
    }
}

// The path part of a link, and its query and fragment, which a rewrite keeps.
fn split_link(url: &str) -> Option<(&str, &str)> {
    let (path, rest) = url.split_at(url.find(['#', '?']).unwrap_or(url.len()));
    let relative = !path.is_empty() && !path.contains(':') && !path.starts_with('/');
    relative.then_some((path, rest))
}

// A link to `other.md` or `other/index.md`, from any folder, opens the doc
// `other` in the same scope, so links written for an editor also work on the web.
pub(super) fn doc_link<'a>(
    url: pulldown_cmark::CowStr<'a>,
    docs_url: &str,
) -> pulldown_cmark::CowStr<'a> {
    let Some((path, rest)) = split_link(&url) else {
        return url;
    };
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let target = match parts.as_slice() {
        [.., parent, "index.md"] if check_part(parent).is_ok() => Some(*parent),
        [.., leaf] => leaf.strip_suffix(".md").filter(|n| check_part(n).is_ok()),
        [] => None,
    };
    match target {
        Some(name) => format!("{docs_url}/{name}{rest}").into(),
        None => url,
    }
}

// A relative link to a file of this doc's folder opens that file. The page
// address has no trailing slash, so the browser would resolve it from the
// docs folder instead. Any other relative link keeps that meaning.
fn link<'a>(
    url: pulldown_cmark::CowStr<'a>,
    docs_url: &str,
    doc: &Doc,
) -> pulldown_cmark::CowStr<'a> {
    let local = split_link(&url).is_some_and(|(path, _)| {
        let rel = path.strip_prefix("./").unwrap_or(path);
        percent_encoding::percent_decode_str(rel)
            .decode_utf8()
            .is_ok_and(|name| asset(doc, &name).is_ok())
    });
    if local {
        file_link(url, docs_url, doc)
    } else {
        doc_link(url, docs_url)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkIdentity {
    ino: u64,
    ctime: i64,
    ctime_nsec: i64,
    len: u64,
}

impl LinkIdentity {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            ino: meta.ino(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            len: meta.len(),
        }
    }
}

#[derive(Default)]
pub struct MarkdownLinkCache {
    entries: BTreeMap<PathBuf, CachedLinks>,
}

#[derive(Clone)]
pub struct CachedLinks {
    identity: LinkIdentity,
    destinations: std::sync::Arc<[(bool, String)]>,
}

impl CachedLinks {
    pub fn resolve(&self, doc: &Doc, scope: &str) -> Vec<String> {
        self.destinations
            .iter()
            .map(|(image, target)| {
                let url = target.as_str().into();
                if *image {
                    file_link(url, scope, doc)
                } else {
                    link(url, scope, doc)
                }
            })
            .map(|url| url.into_string())
            .collect()
    }
}

impl MarkdownLinkCache {
    pub fn retain(&mut self, mut present: impl FnMut(&Path) -> bool) {
        self.entries.retain(|path, _| present(path));
    }

    pub fn identity(doc: &Doc) -> Result<LinkIdentity> {
        let meta = std::fs::symlink_metadata(&doc.path).map_err(|e| Error::io(&doc.path, e))?;
        if meta.file_type().is_symlink() {
            return Err(Error::new("the doc is a symlink"));
        }
        Ok(LinkIdentity::from_meta(&meta))
    }

    pub fn parse(doc: &Doc) -> Result<CachedLinks> {
        use pulldown_cmark::{Event, Parser, Tag};
        use std::io::Read;
        if std::fs::symlink_metadata(&doc.path)
            .map_err(|e| Error::io(&doc.path, e))?
            .file_type()
            .is_symlink()
        {
            return Err(Error::new("the doc is a symlink"));
        }
        let mut file = std::fs::File::open(&doc.path).map_err(|e| Error::io(&doc.path, e))?;
        let meta = file.metadata().map_err(|e| Error::io(&doc.path, e))?;
        let identity = LinkIdentity::from_meta(&meta);
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|e| Error::io(&doc.path, e))?;
        let destinations: std::collections::BTreeSet<(bool, String)> =
            Parser::new_ext(body(&text), markdown_options())
                .filter_map(|event| match event {
                    Event::Start(Tag::Link { dest_url, .. }) => {
                        Some((false, safe_url(dest_url).into_string()))
                    }
                    Event::Start(Tag::Image { dest_url, .. }) => {
                        Some((true, safe_url(dest_url).into_string()))
                    }
                    _ => None,
                })
                .collect();
        Ok(CachedLinks {
            identity,
            destinations: destinations.into_iter().collect(),
        })
    }

    pub fn get(&self, path: &Path, identity: LinkIdentity) -> Option<CachedLinks> {
        self.entries
            .get(path)
            .filter(|entry| entry.identity == identity)
            .cloned()
    }

    pub fn insert(&mut self, path: PathBuf, entry: CachedLinks) {
        self.entries.insert(path, entry);
    }

    pub fn links(&mut self, doc: &Doc, scope: &str) -> Result<Vec<String>> {
        let identity = Self::identity(doc)?;
        let entry = match self.get(&doc.path, identity) {
            Some(entry) => entry,
            None => {
                let parsed = Self::parse(doc)?;
                self.insert(doc.path.clone(), parsed.clone());
                parsed
            }
        };
        Ok(entry.resolve(doc, scope))
    }
}

fn file_link<'a>(
    url: pulldown_cmark::CowStr<'a>,
    docs_url: &str,
    doc: &Doc,
) -> pulldown_cmark::CowStr<'a> {
    match split_link(&url) {
        Some((path, rest)) => format!(
            "{docs_url}/{}/{FILES}/{}{rest}",
            doc.name,
            path.trim_start_matches("./")
        )
        .into(),
        _ => url,
    }
}

#[cfg(test)]
mod mail_tests {
    use super::*;

    #[test]
    fn the_start_of_a_text_is_whole_blocks_that_nothing_can_press() {
        let text = "# The plan\n\nRead [this](https://example.com) and ![a flow](x.png).\n\n## Risk\n\n<script>alert(1)</script>\n\n:::question mode=single key=a\nWhich?\n- [ ] One\n:::\n\nThe end.\n";
        let (html, more) = render_start(text, 1000);
        assert!(!more);
        assert!(html.contains("<p>Read this and a flow.</p>"), "{html}");
        assert!(html.contains("<p><strong>Risk</strong></p>"), "{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        assert!(html.contains("The end."), "{html}");
        for gone in ["The plan", "<a", "<img", "<script", "TOKEN", "Which?"] {
            assert!(!html.contains(gone), "{gone} in {html}");
        }
        let (html, more) = render_start("One two.\n\nThree four.\n", 5);
        assert_eq!((html.trim(), more), ("<p>One two.</p>", true));
        let list = "- a word\n".repeat(50);
        let (html, more) = render_start(&list, 30);
        assert!(more && html.len() < 400, "{html}");
        assert_eq!(html.matches("<li>").count(), html.matches("</li>").count());
        assert!(html.trim_end().ends_with("</ul>"), "{html}");
    }

    #[test]
    fn mail_renders_markdown_and_keeps_raw_html_as_text() {
        let html = render_mail(
            "## Why\n\n- one\n- **two**\n\n> said\n\n<script>alert(1)</script>\n\n[x](javascript:alert(1))",
            "m7",
        );
        assert!(html.contains("<h2 id=\"m7-why\""), "{html}");
        assert!(html.contains("<strong>two</strong>"), "{html}");
        assert!(html.contains("<blockquote"), "{html}");
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
    }

    #[test]
    fn mail_keeps_a_leading_rule_and_leaves_mermaid_to_the_page() {
        let html = render_mail(
            "---\nnot: frontmatter\n---\n\n```mermaid\nflowchart LR\n  A --> B\n```\n",
            "m1",
        );
        assert!(html.contains("not: frontmatter"), "{html}");
        assert!(html.contains("<code class=\"language-mermaid\">"), "{html}");
    }

    #[test]
    fn mail_shows_server_images_and_holds_other_sites_images() {
        let html = render_mail(
            "![flow](/p/demo/docs/plan/files/flow.png) ![cat \"pic\"](https://img.example.com/c.png?a=1&b=2) ![rel](pic.png) ![x](//evil.example/x.png)",
            "m1",
        );
        assert!(
            html.contains("<img src=\"/p/demo/docs/plan/files/flow.png\" alt=\"flow\""),
            "{html}"
        );
        assert!(
            !html.contains("<img src=\"https://img.example.com"),
            "{html}"
        );
        assert!(
            html.contains("data-img-src=\"https://img.example.com/c.png?a=1&amp;b=2\""),
            "{html}"
        );
        assert!(html.contains("Image from img.example.com"), "{html}");
        assert!(
            html.contains("<span class=\"mail-img-alt\">cat \"pic\"</span></button>"),
            "{html}"
        );
        assert!(html.contains("<img src=\"\" alt=\"rel\""), "{html}");
        assert!(!html.contains("evil.example/x.png\""), "{html}");
    }
}

#[cfg(test)]
mod mermaid_tests {
    use super::*;

    #[test]
    fn mermaid_blocks_are_found_with_their_line() {
        let text = "---\nstatus: draft\n---\n# Plan\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n```rust\nfn main() {}\n```\n\n- item\n\n  ```Mermaid title\n  pie\n  ```\n";
        let blocks = mermaid_blocks(text);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert_eq!(blocks[0].number, 1);
        assert_eq!(blocks[0].line, 7);
        assert_eq!(blocks[0].code, "flowchart LR\n  A --> B\n");
        assert_eq!(blocks[1].number, 2);
        assert_eq!(blocks[1].line, 18);
        assert_eq!(blocks[1].code, "pie\n");
    }
}

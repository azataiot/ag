use super::frontmatter::body;
use super::slugify;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionBlock {
    pub key: String,
    pub prompt: String,
    pub multi: bool,
    pub typed: bool,
    pub valid: bool,
    pub options: Vec<QuestionOption>,
}

fn unique_slug(base: &str, seen: &mut std::collections::HashMap<String, usize>) -> String {
    let count = seen.entry(base.to_string()).or_insert(0);
    *count += 1;
    if *count == 1 {
        base.to_string()
    } else {
        format!("{base}-{}", *count)
    }
}

pub(super) fn question_token(index: usize) -> String {
    format!("A3TQUESTIONBLOCKTOKEN{index}END")
}

#[derive(Default)]
pub struct ParsedQuestions {
    pub(super) markdown: String,
    // The line of the source that each line of `markdown` comes from, empty
    // when they are the same, and the lines of each block.
    pub(super) origin: Vec<usize>,
    pub(super) spans: Vec<std::ops::Range<usize>>,
    pub blocks: Vec<QuestionBlock>,
    pub errors: Vec<String>,
}

pub fn document_questions(markdown: &str) -> ParsedQuestions {
    let content = body(markdown);
    let prefix = &markdown[..markdown.len() - content.len()];
    extract_questions(content, prefix.lines().count())
}

pub(super) fn extract_questions(body: &str, line_offset: usize) -> ParsedQuestions {
    if !body.contains(":::question") {
        return ParsedQuestions {
            markdown: body.to_owned(),
            ..Default::default()
        };
    }
    let line_starts: Vec<_> = std::iter::once(0)
        .chain(body.match_indices('\n').map(|(offset, _)| offset + 1))
        .collect();
    let mut code_lines = vec![false; line_starts.len()];
    for (event, span) in pulldown_cmark::Parser::new(body).into_offset_iter() {
        if matches!(
            event,
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::CodeBlock(_))
        ) {
            let start = line_starts.partition_point(|&offset| offset <= span.start) - 1;
            let end = line_starts.partition_point(|&offset| offset < span.end);
            code_lines[start..end].fill(true);
        }
    }
    let mut errors = Vec::new();
    let mut out = Vec::new();
    let mut origin = Vec::new();
    let mut spans = Vec::new();
    let mut questions = Vec::new();
    let mut seen_keys = std::collections::HashMap::new();
    let lines: Vec<&str> = body.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if code_lines[i] {
            out.push(line.to_string());
            origin.push(i);
            i += 1;
            continue;
        }
        if trimmed == ":::question" || trimmed.starts_with(":::question ") {
            let header_rest = trimmed.strip_prefix(":::question").unwrap_or("").trim();
            let mut end = i + 1;
            let mut aborted = false;
            while end < lines.len() && lines[end].trim() != ":::" {
                let inner = lines[end].trim();
                if inner == ":::question" || inner.starts_with(":::question ") || code_lines[end] {
                    aborted = true;
                    break;
                }
                end += 1;
            }
            if !aborted && end < lines.len() {
                let block_lines = &lines[i + 1..end];
                let line = line_offset + i + 1;
                if let Some(q) =
                    parse_question(header_rest, block_lines, &mut seen_keys, line, &mut errors)
                {
                    let indent = &lines[i][..lines[i].len() - lines[i].trim_start().len()];
                    let idx = questions.len();
                    questions.push(q);
                    out.push(String::new());
                    out.push(format!("{indent}{}", question_token(idx)));
                    out.push(String::new());
                    origin.extend([i; 3]);
                    spans.push(i..end + 1);
                    i = end + 1;
                    continue;
                }
            } else if header_rest
                .split_whitespace()
                .any(|word| word.starts_with("mode="))
            {
                errors.push(format!(
                    "line {} ({header_rest}): close the question with :::",
                    line_offset + i + 1
                ));
            }
        }
        out.push(line.to_string());
        origin.push(i);
        i += 1;
    }

    ParsedQuestions {
        markdown: out.join("\n"),
        origin,
        spans,
        blocks: questions,
        errors,
    }
}

fn parse_question(
    header_rest: &str,
    lines: &[&str],
    seen_keys: &mut std::collections::HashMap<String, usize>,
    line_number: usize,
    errors: &mut Vec<String>,
) -> Option<QuestionBlock> {
    let error_count = errors.len();
    let modes: Vec<_> = header_rest
        .split_whitespace()
        .filter_map(|t| t.strip_prefix("mode="))
        .collect();
    let mode = modes.first().copied();
    let typed = mode.is_some();
    let mut key = header_rest
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("key=").or_else(|| tok.strip_prefix("id=")))
        .map(|v| v.trim_matches('"').trim_matches('\'').to_string());
    let mut multi = header_rest
        .split_whitespace()
        .any(|t| t == "multi" || t.eq_ignore_ascii_case("multi=true"));
    let mut prompt_parts = Vec::new();
    let mut options: Vec<QuestionOption> = Vec::new();
    let mut recommended_name: Option<String> = None;

    for raw in lines {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("key:") {
            let v = rest.trim().trim_matches('"');
            if !v.is_empty() {
                key = Some(v.to_string());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("multi:") {
            multi = rest.trim().eq_ignore_ascii_case("true");
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Recommended:")
            .or_else(|| line.strip_prefix("recommended:"))
        {
            let v = rest.trim();
            if !v.is_empty() {
                recommended_name = Some(v.to_string());
            }
            continue;
        }
        if let Some(opt) = line
            .strip_prefix("- [ ] ")
            .or_else(|| line.strip_prefix("* [ ] "))
            .or_else(|| line.strip_prefix("- [x] "))
            .or_else(|| line.strip_prefix("- [X] "))
        {
            let trimmed = opt.trim();
            let rec = trimmed.ends_with("(Recommended)") || trimmed.ends_with("(recommended)");
            let label = trimmed
                .strip_suffix("(Recommended)")
                .or_else(|| trimmed.strip_suffix("(recommended)"))
                .unwrap_or(trimmed)
                .trim()
                .to_string();
            if !label.is_empty() {
                options.push(QuestionOption {
                    label,
                    recommended: rec,
                });
            }
            continue;
        }
        prompt_parts.push(line.trim_start_matches('#').trim());
    }

    if let Some(rec) = recommended_name {
        for opt in &mut options {
            if opt.label.eq_ignore_ascii_case(&rec) {
                opt.recommended = true;
            }
        }
    }

    let prompt = prompt_parts.join(" ");
    if !typed && prompt.is_empty() && options.is_empty() {
        return None;
    }
    if let Some(mode) = mode {
        let key = key.as_deref().unwrap_or("");
        let mut report =
            |message: &str| errors.push(format!("line {line_number} ({key}): {message}"));
        if key.is_empty() || key != slugify(key) || key.len() > 72 {
            report(
                "give the question a stable lowercase key of at most 72 letters, digits or hyphens",
            );
        }
        if seen_keys.contains_key(&slugify(key)) {
            report("give each question a unique key");
        }
        if modes.len() != 1
            || header_rest
                .split_whitespace()
                .any(|t| t == "multi" || t.starts_with("multi="))
            || lines.iter().any(|l| l.trim().starts_with("multi:"))
        {
            report("use one mode declaration");
        }
        if !matches!(mode, "single" | "multiple" | "boolean") {
            report("choose mode=single, boolean, or multiple");
        }
        multi = mode == "multiple";
        if prompt.is_empty() || options.len() < 2 {
            report("write a prompt and at least two choices");
        }
        let labels: std::collections::BTreeSet<_> =
            options.iter().map(|o| o.label.as_str()).collect();
        if labels.len() != options.len() {
            report("give each choice a distinct label");
        }
        if mode == "boolean" && labels != ["Yes", "No"].into_iter().collect() {
            report("use Yes and No for a boolean question");
        }
        if options.iter().filter(|o| o.recommended).count() != 1 {
            report("mark exactly one choice (Recommended)");
        }
    }
    let raw_key = key.unwrap_or_else(|| slugify(&prompt));
    let mut safe_key: String = slugify(&raw_key).chars().take(72).collect();
    safe_key = safe_key.trim_end_matches('-').to_string();
    if safe_key.is_empty() {
        safe_key = "question".to_string();
    }
    let mut key = unique_slug(&safe_key, seen_keys);
    while key != safe_key && seen_keys.contains_key(&key) {
        key = unique_slug(&safe_key, seen_keys);
    }
    seen_keys.entry(key.clone()).or_insert(1);
    Some(QuestionBlock {
        key,
        prompt,
        multi,
        typed,
        valid: errors.len() == error_count,
        options,
    })
}

pub fn next_question<'a>(
    questions: &'a [QuestionBlock],
    answers: &[crate::comments::QuestionAnswer],
    after: Option<&str>,
) -> Option<&'a QuestionBlock> {
    let start = questions
        .iter()
        .position(|q| Some(q.key.as_str()) == after)
        .map_or(0, |i| i + 1);
    questions[start..]
        .iter()
        .chain(&questions[..start])
        .find(|q| !answers.iter().any(|a| a.question == q.key))
}

pub fn render_questions_into_html(
    html: &str,
    questions: &[QuestionBlock],
    answers: &[crate::comments::QuestionAnswer],
    action_url: &str,
) -> String {
    let mut out = html.to_string();
    for idx in 0..questions.len() {
        let card = question_card(idx, questions, answers, action_url);
        let dir_token = format!("<p dir=\"auto\">{}</p>", question_token(idx));
        if out.contains(&dir_token) {
            out = out.replacen(&dir_token, &card, 1);
        } else {
            let plain_token = format!("<p>{}</p>", question_token(idx));
            out = out.replacen(&plain_token, &card, 1);
        }
    }
    out
}

pub(super) fn question_card(
    idx: usize,
    questions: &[QuestionBlock],
    answers: &[crate::comments::QuestionAnswer],
    action_url: &str,
) -> String {
    use pulldown_cmark_escape::escape_html;
    let q = &questions[idx];
    let answer = answers.iter().find(|a| a.question == q.key);
    let mut card = String::new();
    card.push_str("<form class=\"q-card");
    if answer.is_some() {
        card.push_str(" is-answered");
    }
    card.push_str("\" tabindex=\"-1\" id=\"a3t_question-");
    card.push_str(&q.key);
    card.push_str("\" method=\"post\" action=\"");
    let _ = escape_html(&mut card, action_url);
    card.push_str("\" data-question=\"");
    let _ = escape_html(&mut card, &q.key);
    card.push_str("\"><input type=\"hidden\" name=\"question\" value=\"");
    let _ = escape_html(&mut card, &q.key);
    card.push_str("\"><div class=\"q-head\"><span class=\"q-eyebrow\">");
    card.push_str(&format!("Question {} of {}", idx + 1, questions.len()));
    card.push_str("</span></div>");
    if let Some(a) = answer {
        card.push_str("<details><summary dir=\"auto\"><strong>");
        let _ = escape_html(&mut card, &q.prompt);
        card.push_str("</strong> &middot; ");
        for (at, choice) in a.choices.iter().enumerate() {
            card.push_str(if at == 0 { "<span>" } else { ", <span>" });
            let _ = escape_html(&mut card, choice);
            card.push_str("</span>");
        }
        if !a.note.is_empty() {
            card.push(' ');
            let _ = escape_html(&mut card, &a.note);
        }
        card.push_str(" <span class=\"q-edit\">Edit answer</span></summary>");
    }
    card.push_str("<fieldset><legend class=\"q-prompt\" dir=\"auto\">");
    let _ = escape_html(&mut card, &q.prompt);
    card.push_str("</legend>");
    if !q.options.is_empty() {
        let input_type = if q.multi { "checkbox" } else { "radio" };
        card.push_str("<div class=\"q-options\">");
        for opt in &q.options {
            let checked = answer.is_some_and(|a| a.listed_choices().contains(&opt.label));
            card.push_str("<label class=\"q-opt\"><input type=\"");
            card.push_str(input_type);
            card.push_str("\" name=\"choices\" value=\"");
            let _ = escape_html(&mut card, &opt.label);
            card.push('"');
            if q.typed && !q.multi {
                card.push_str(" required");
            }
            if checked {
                card.push_str(" checked");
            }
            card.push_str("><span class=\"q-opt-label\" dir=\"auto\">");
            let _ = escape_html(&mut card, &opt.label);
            card.push_str("</span>");
            if opt.recommended {
                card.push_str("<span class=\"q-rec\">Recommended</span>");
            }
            card.push_str("</label>");
        }
        let custom = answer.and_then(|a| a.custom_choice.as_deref());
        card.push_str("<div class=\"q-opt q-custom\"><label><input type=\"");
        card.push_str(input_type);
        card.push_str("\" name=\"choices\" value=\"\"");
        if custom.is_some() {
            card.push_str(" checked");
        }
        card.push_str("><span id=\"a3t_custom-label-");
        card.push_str(&q.key);
        card.push_str("\">Write my own answer</span></label><input class=\"q-custom-text\" type=\"text\" dir=\"auto\" name=\"custom_choice\" aria-labelledby=\"a3t_custom-label-");
        card.push_str(&q.key);
        card.push_str("\" value=\"");
        let _ = escape_html(&mut card, custom.unwrap_or_default());
        card.push_str("\"></div>");
        card.push_str("</div>");
    }
    card.push_str("<div class=\"q-foot\"><input class=\"q-note\" type=\"text\" dir=\"auto\" aria-label=\"Optional note\" name=\"note\" placeholder=\"");
    card.push_str(if !q.options.is_empty() {
        "Optional note"
    } else {
        "Optional note or custom choice"
    });
    card.push_str("\" value=\"");
    if let Some(a) = answer {
        let _ = escape_html(&mut card, &a.note);
    }
    card.push_str("\">");
    let next = next_question(questions, answers, Some(&q.key)).filter(|next| next.key != q.key);
    if answer.is_none()
        && let Some(next) = next
    {
        card.push_str("<a class=\"q-skip\" href=\"#a3t_question-");
        card.push_str(&next.key);
        card.push_str("\">Skip for now</a>");
    }
    card.push_str("<button type=\"submit\" class=\"q-save\">");
    card.push_str(if answer.is_some() {
        "Update answer"
    } else if next.is_some() {
        "Save and next"
    } else {
        "Save and finish"
    });
    card.push_str("</button></div><p class=\"q-status\" role=\"status\"></p></fieldset>");
    if answer.is_some() {
        card.push_str("</details>");
    }
    card.push_str("</form>");

    card
}

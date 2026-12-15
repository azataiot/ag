// Questions in mail. An agent asks with the same `:::question` blocks a doc
// uses; a person it names answers them all in one go, and the answer goes
// back as a reply whose body says the picks in a line and again, for a
// program, in an `ag-answers` block of JSON.

use super::questions::{QuestionBlock, extract_questions};
use crate::{Error, Result};
use pulldown_cmark_escape::escape_html;
use serde::{Deserialize, Serialize};

// The info string of the fenced block that holds the answers as JSON.
pub const ANSWERS_FENCE: &str = "ag-answers";

// The questions a mail body asks, and what is wrong with any of them.
pub fn mail_questions(body: &str) -> (Vec<QuestionBlock>, Vec<String>) {
    let parsed = extract_questions(body, 0);
    (parsed.blocks, parsed.errors)
}

// One question's answer: the choices picked, a choice of the person's own
// and a note, any of which may be missing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MailAnswer {
    pub question: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl MailAnswer {
    fn is_empty(&self) -> bool {
        self.choices.is_empty() && self.own.is_none() && self.note.is_empty()
    }
}

// The answers to one message's questions, as the reply carries them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AnswerSheet {
    pub message: i64,
    pub answers: Vec<MailAnswer>,
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Checks answers against the questions, in the questions' order: every
// question answered, each choice one the question offers, one pick for a
// single-choice question. Fills in each prompt from the question.
pub fn check_answers(
    questions: &[QuestionBlock],
    answers: &[MailAnswer],
) -> Result<Vec<MailAnswer>> {
    for a in answers {
        if !questions.iter().any(|q| q.key == a.question) {
            return Err(Error::invalid(format!(
                "no question {} in this message",
                a.question
            )));
        }
    }
    let mut out = Vec::new();
    let mut missing = Vec::new();
    for q in questions {
        let given = answers
            .iter()
            .find(|a| a.question == q.key && !a.is_empty());
        let Some(given) = given else {
            missing.push(q.key.clone());
            continue;
        };
        let own = given
            .own
            .as_deref()
            .map(one_line)
            .filter(|own| !own.is_empty());
        let mut choices = Vec::new();
        for choice in &given.choices {
            let Some(option) = q.options.iter().find(|o| &o.label == choice) else {
                return Err(Error::invalid(format!("{} has no choice {choice}", q.key)));
            };
            if !choices.contains(&option.label) {
                choices.push(option.label.clone());
            }
        }
        if choices.is_empty() && own.is_none() {
            missing.push(q.key.clone());
            continue;
        }
        if !q.multi && choices.len() + usize::from(own.is_some()) > 1 {
            return Err(Error::invalid(format!("{} takes one choice", q.key)));
        }
        out.push(MailAnswer {
            question: q.key.clone(),
            prompt: q.prompt.clone(),
            choices,
            own,
            note: given.note.trim().to_string(),
        });
    }
    if !missing.is_empty() {
        return Err(Error::invalid(format!(
            "answer every question: {} still open",
            missing.join(", ")
        )));
    }
    Ok(out)
}

// The reply's body: the picks in one line, such as `d3 A, d5 A+B`, then
// the same answers as JSON for a program to read.
pub fn answer_body(message: i64, answers: &[MailAnswer]) -> String {
    let picks: Vec<String> = answers
        .iter()
        .map(|a| {
            let mut text = format!("{} ", a.question);
            let mut parts = a.choices.clone();
            if let Some(own) = &a.own {
                parts.push(format!("\"{}\"", one_line(own)));
            }
            text.push_str(&parts.join("+"));
            if !a.note.is_empty() {
                text.push_str(&format!(" ({})", one_line(&a.note)));
            }
            text
        })
        .collect();
    let sheet = AnswerSheet {
        message,
        answers: answers.to_vec(),
    };
    // A backtick only ever sits inside a JSON string, where ` reads
    // the same and cannot close the fence.
    let json = serde_json::to_string(&sheet)
        .unwrap_or_default()
        .replace('`', "\\u0060");
    format!(
        "Answers to #{message}: {}\n\n```{ANSWERS_FENCE}\n{json}\n```\n",
        picks.join(", ")
    )
}

// The line span of the answers block in a body, and its sheet.
fn sheet_span(body: &str) -> Option<(usize, usize, AnswerSheet)> {
    let lines: Vec<&str> = body.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.trim_end() == format!("```{ANSWERS_FENCE}"))?;
    let end = start
        + 1
        + lines[start + 1..]
            .iter()
            .position(|l| l.trim_end() == "```")?;
    let json = lines[start + 1..end].join("\n");
    let sheet = serde_json::from_str(&json).ok()?;
    Some((start, end, sheet))
}

// The answers a reply carries, if its body has an answers block.
pub fn answers_in(body: &str) -> Option<AnswerSheet> {
    sheet_span(body).map(|(_, _, sheet)| sheet)
}

pub(super) const SHEET_TOKEN: &str = "AGMAILANSWERSHEETTOKEN";

// The body with its answers block swapped for a token paragraph, and the
// sheet, for the page to show as a list.
pub(super) fn take_sheet(body: &str) -> (String, Option<AnswerSheet>) {
    let Some((start, end, sheet)) = sheet_span(body) else {
        return (body.to_string(), None);
    };
    let lines: Vec<&str> = body.lines().collect();
    let mut out: Vec<&str> = lines[..start].to_vec();
    out.extend(["", SHEET_TOKEN, ""]);
    out.extend(&lines[end + 1..]);
    (out.join("\n"), Some(sheet))
}

pub(super) fn sheet_html(sheet: &AnswerSheet) -> String {
    let mut out = String::from("<div class=\"mail-answers\"><dl>");
    for a in &sheet.answers {
        out.push_str("<dt dir=\"auto\">");
        let _ = escape_html(
            &mut out,
            if a.prompt.is_empty() {
                &a.question
            } else {
                &a.prompt
            },
        );
        out.push_str("</dt><dd dir=\"auto\">");
        let mut parts = a.choices.clone();
        if let Some(own) = &a.own {
            parts.push(own.clone());
        }
        let _ = escape_html(&mut out, &parts.join(", "));
        if !a.note.is_empty() {
            out.push_str("<span class=\"mail-answer-note\">");
            let _ = escape_html(&mut out, &a.note);
            out.push_str("</span>");
        }
        out.push_str("</dd>");
    }
    out.push_str("</dl></div>");
    out
}

// One question as a card. With a form id, its inputs belong to that form
// and the reader can pick; without one they show the choices only.
pub(super) fn card(
    q: &QuestionBlock,
    index: usize,
    total: usize,
    form: Option<&str>,
    prior: Option<&MailAnswer>,
) -> String {
    let mut out = String::from("<fieldset class=\"q-card mail-q");
    if prior.is_some() {
        out.push_str(" is-answered");
    }
    out.push_str("\" data-question=\"");
    let _ = escape_html(&mut out, &q.key);
    out.push('"');
    if form.is_none() {
        out.push_str(" disabled");
    }
    out.push_str("><div class=\"q-head\"><span class=\"q-eyebrow\">");
    out.push_str(&format!("Question {} of {total}", index + 1));
    out.push_str(" &middot; ");
    let _ = escape_html(&mut out, &q.key);
    out.push_str("</span></div><p class=\"q-prompt\" dir=\"auto\">");
    let _ = escape_html(&mut out, &q.prompt);
    out.push_str("</p>");
    let attach = |out: &mut String| {
        if let Some(form) = form {
            out.push_str(" form=\"");
            let _ = escape_html(&mut *out, form);
            out.push('"');
        }
    };
    let input_type = if q.multi { "checkbox" } else { "radio" };
    let name = format!("q-{}", q.key);
    out.push_str("<div class=\"q-options\">");
    for opt in &q.options {
        out.push_str("<label class=\"q-opt\"><input type=\"");
        out.push_str(input_type);
        out.push_str("\" name=\"");
        let _ = escape_html(&mut out, &name);
        out.push_str("\" value=\"");
        let _ = escape_html(&mut out, &opt.label);
        out.push('"');
        attach(&mut out);
        if !q.multi {
            out.push_str(" required");
        }
        if prior.is_some_and(|p| p.choices.contains(&opt.label)) {
            out.push_str(" checked");
        }
        out.push_str("><span class=\"q-opt-label\" dir=\"auto\">");
        let _ = escape_html(&mut out, &opt.label);
        out.push_str("</span>");
        if opt.recommended {
            out.push_str("<span class=\"q-rec\">Recommended</span>");
        }
        out.push_str("</label>");
    }
    if form.is_some() {
        let own = prior.and_then(|p| p.own.as_deref());
        if !q.options.is_empty() {
            out.push_str("<div class=\"q-opt q-custom\"><label><input type=\"");
            out.push_str(input_type);
            out.push_str("\" name=\"");
            let _ = escape_html(&mut out, &name);
            out.push_str("\" value=\"\"");
            attach(&mut out);
            if !q.multi {
                out.push_str(" required");
            }
            if own.is_some() {
                out.push_str(" checked");
            }
            out.push_str("><span>Write my own answer</span></label>");
        } else {
            out.push_str("<div class=\"q-opt q-custom\">");
        }
        out.push_str("<input class=\"q-custom-text\" type=\"text\" dir=\"auto\" name=\"own-");
        let _ = escape_html(&mut out, &q.key);
        out.push_str("\" aria-label=\"Your own answer\" placeholder=\"Your own answer\"");
        attach(&mut out);
        out.push_str(" value=\"");
        let _ = escape_html(&mut out, own.unwrap_or_default());
        out.push_str("\"></div>");
    }
    out.push_str("</div>");
    if form.is_some() {
        out.push_str("<input class=\"q-note\" type=\"text\" dir=\"auto\" name=\"note-");
        let _ = escape_html(&mut out, &q.key);
        out.push_str("\" aria-label=\"Optional note\" placeholder=\"Optional note\"");
        attach(&mut out);
        out.push_str(" value=\"");
        let _ = escape_html(&mut out, prior.map(|p| p.note.as_str()).unwrap_or_default());
        out.push_str("\">");
    }
    out.push_str("</fieldset>");
    out
}

// Reads the answers a form posted: `q-KEY` for each choice, `own-KEY` for a
// choice of one's own, `note-KEY` for a note.
pub fn answers_from_form(pairs: &[(String, String)]) -> Vec<MailAnswer> {
    fn entry(out: &mut Vec<MailAnswer>, key: &str) -> usize {
        match out.iter().position(|a| a.question == key) {
            Some(i) => i,
            None => {
                out.push(MailAnswer {
                    question: key.to_string(),
                    ..MailAnswer::default()
                });
                out.len() - 1
            }
        }
    }
    let mut out: Vec<MailAnswer> = Vec::new();
    // A question with choices posts an empty `q-KEY` when "Write my own
    // answer" is picked; text left in the box after another choice was
    // picked is not an answer.
    let mut picked_own: Vec<&str> = Vec::new();
    let mut has_choices: Vec<&str> = Vec::new();
    for (name, value) in pairs {
        if let Some(key) = name.strip_prefix("q-") {
            let i = entry(&mut out, key);
            has_choices.push(key);
            if value.is_empty() {
                picked_own.push(key);
            } else {
                out[i].choices.push(value.clone());
            }
        } else if let Some(key) = name.strip_prefix("own-") {
            let i = entry(&mut out, key);
            let own = value.trim();
            if !own.is_empty() {
                out[i].own = Some(own.to_string());
            }
        } else if let Some(key) = name.strip_prefix("note-") {
            let i = entry(&mut out, key);
            out[i].note = value.trim().to_string();
        }
    }
    for a in &mut out {
        let key = a.question.as_str();
        if has_choices.contains(&key) && !picked_own.contains(&key) {
            a.own = None;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASK: &str = "Three choices for you.\n\n:::question mode=single key=d3\nWhich store?\n- [ ] A (Recommended)\n- [ ] B\n:::\n\n:::question mode=multiple key=d5\nWhich hosts?\n- [ ] A (Recommended)\n- [ ] B\n:::\n";

    #[test]
    fn answers_go_back_as_a_line_and_as_json() {
        let (questions, errors) = mail_questions(ASK);
        assert!(errors.is_empty(), "{errors:?}");
        let given = answers_from_form(&[
            ("q-d3".into(), "A".into()),
            ("own-d3".into(), "".into()),
            ("note-d3".into(), "".into()),
            ("q-d5".into(), "A".into()),
            ("q-d5".into(), "".into()),
            ("own-d5".into(), "a `third` one".into()),
            ("note-d5".into(), "soon".into()),
        ]);
        let answers = check_answers(&questions, &given).unwrap();
        let body = answer_body(12, &answers);
        assert!(
            body.starts_with("Answers to #12: d3 A, d5 A+\"a `third` one\" (soon)\n"),
            "{body}"
        );
        let json = body.split("```ag-answers\n").nth(1).unwrap();
        assert!(!json.trim_end().trim_end_matches("```").contains('`'));
        let sheet = answers_in(&body).unwrap();
        assert_eq!(sheet.message, 12);
        assert_eq!(sheet.answers[0].prompt, "Which store?");
        assert_eq!(sheet.answers[1].own.as_deref(), Some("a `third` one"));
    }

    #[test]
    fn an_own_answer_counts_only_when_it_is_picked() {
        let (questions, _) = mail_questions(ASK);
        // Text left in the box after picking a listed choice is ignored.
        let given = answers_from_form(&[
            ("q-d3".into(), "B".into()),
            ("own-d3".into(), "left over".into()),
            ("q-d5".into(), "".into()),
            ("own-d5".into(), "my own host".into()),
        ]);
        let answers = check_answers(&questions, &given).unwrap();
        assert_eq!(answers[0].choices, vec!["B".to_string()]);
        assert_eq!(answers[0].own, None);
        assert!(answers[1].choices.is_empty());
        assert_eq!(answers[1].own.as_deref(), Some("my own host"));
        // Picking it with nothing typed leaves the question open.
        let given = answers_from_form(&[
            ("q-d3".into(), "".into()),
            ("own-d3".into(), " ".into()),
            ("q-d5".into(), "A".into()),
        ]);
        let err = check_answers(&questions, &given).unwrap_err().to_string();
        assert!(err.contains("d3"), "{err}");
    }

    #[test]
    fn every_question_needs_an_answer_from_its_own_choices() {
        let (questions, _) = mail_questions(ASK);
        let only = |pairs: &[(&str, &str)]| {
            let pairs: Vec<_> = pairs
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect();
            check_answers(&questions, &answers_from_form(&pairs))
                .unwrap_err()
                .to_string()
        };
        assert!(only(&[("q-d3", "A")]).contains("d5 still open"));
        assert!(only(&[("q-d3", "C"), ("q-d5", "A")]).contains("no choice C"));
        assert!(
            only(&[("q-d3", "A"), ("q-d3", ""), ("own-d3", "x"), ("q-d5", "A")])
                .contains("one choice")
        );
        assert!(only(&[("q-d9", "A")]).contains("no question d9"));
    }
}

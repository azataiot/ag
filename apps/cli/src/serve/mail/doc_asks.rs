// Docs a mail links that hold questions for its reader. When questions need
// more context than a mail carries, an agent writes them in an ag doc and
// sends a short mail with the doc's link; the inbox then counts that doc's
// open questions as the mail's own.

use ag_core::docs::{self, Scope};
use ag_core::{Home, comments};
use std::collections::HashMap;

// A doc a mail links, with the questions in it and how many still wait on
// an answer.
#[derive(Clone)]
pub(in crate::serve) struct DocAsk {
    pub(in crate::serve) href: String,
    pub(in crate::serve) title: String,
    pub(in crate::serve) asked: i64,
    pub(in crate::serve) open: i64,
}

// The names of the docs of `project` that a mail body links, in the order
// they first show: `/p/<project>/docs/<name>`, as `ag url` prints it, with or
// without the server's address in front.
pub(in crate::serve) fn linked_docs(body: &str, project: &str) -> Vec<String> {
    let needle = format!("/p/{project}/docs/");
    let mut names = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find(&needle) {
        let after = &rest[at + needle.len()..];
        let end = after
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, ')' | ']' | '>' | '<' | '"' | '\'' | '`' | '?' | '#')
            })
            .unwrap_or(after.len());
        let raw = after[..end]
            .trim_end_matches(['.', ',', ';', ':', '!'])
            .trim_end_matches('/');
        let name = percent_encoding::percent_decode_str(raw)
            .decode_utf8_lossy()
            .into_owned();
        if !name.is_empty()
            && !name.split('/').any(|p| p == ".." || p.is_empty())
            && !names.contains(&name)
        {
            names.push(name);
        }
        rest = &after[end..];
    }
    names
}

// The questions in the docs a mail links, each doc read once per page.
pub(in crate::serve) struct DocAsks<'a> {
    home: &'a Home,
    seen: HashMap<(String, String), Option<DocAsk>>,
}

impl<'a> DocAsks<'a> {
    pub(in crate::serve) fn new(home: &'a Home) -> Self {
        DocAsks {
            home,
            seen: HashMap::new(),
        }
    }

    // The linked docs of `project` in `body` that ask questions. A doc that
    // cannot be found or read, or that asks nothing, is left out.
    pub(in crate::serve) fn of(&mut self, body: &str, project: &str) -> Vec<DocAsk> {
        linked_docs(body, project)
            .into_iter()
            .filter_map(|name| {
                let key = (project.to_string(), name);
                if !self.seen.contains_key(&key) {
                    let found = read(self.home, &key.0, &key.1);
                    self.seen.insert(key.clone(), found);
                }
                self.seen[&key].clone()
            })
            .collect()
    }
}

fn read(home: &Home, project: &str, name: &str) -> Option<DocAsk> {
    let doc = docs::find(home, Scope::Project(project), name).ok()?;
    let text = docs::read(&doc).ok()?;
    let keys: Vec<String> = docs::document_questions(&text)
        .blocks
        .into_iter()
        .map(|q| q.key)
        .collect();
    if keys.is_empty() {
        return None;
    }
    let answered = comments::load(&doc.comments_dir())
        .map(|l| l.questions)
        .unwrap_or_default();
    let open = keys
        .iter()
        .filter(|k| !answered.iter().any(|a| &a.question == *k))
        .count();
    Some(DocAsk {
        href: format!(
            "{}/{}",
            Scope::Project(project).web_path(),
            crate::serve::docs::href_path(&doc.name)
        ),
        title: doc.title(),
        asked: keys.len() as i64,
        open: open as i64,
    })
}

#[cfg(test)]
mod tests {
    use super::linked_docs;

    #[test]
    fn a_mail_links_docs_of_its_own_project_by_their_address() {
        let body = "Questions are in [the plan](https://ag.example/p/dawut/docs/plans/ocr-plan). \
                    See also /p/dawut/docs/notes#open, <https://ag.example/p/dawut/docs/plans/ocr-plan>, \
                    /p/other/docs/secret and /p/dawut/docs/../x.";
        assert_eq!(linked_docs(body, "dawut"), vec!["plans/ocr-plan", "notes"]);
    }

    #[test]
    fn an_encoded_name_is_read_as_written() {
        assert_eq!(
            linked_docs("https://h/p/dawut/docs/my%20plan.", "dawut"),
            vec!["my plan"]
        );
    }
}

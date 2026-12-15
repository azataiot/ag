// The mail list reads like a mail client's: one row per conversation, a
// message and the replies to it, with a subject taken from the first line
// of its first message, and a short plain text of the newest one.

use std::collections::HashMap;

// How the list is ordered. Newest first is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    // The conversation with the newest message first.
    Newest,
    // By the number of the mail that started it, the highest first.
    Number,
    // By the number of the mail that started it, the lowest first.
    Oldest,
    // Conversations with mail unread for the viewer first, then newest.
    Unread,
    // By room name, then newest.
    Room,
    // By who started the conversation, then newest.
    Sender,
}

impl Sort {
    pub(super) const ALL: [Sort; 6] = [
        Sort::Newest,
        Sort::Number,
        Sort::Oldest,
        Sort::Unread,
        Sort::Room,
        Sort::Sender,
    ];

    // A value from the address; anything else is the default.
    pub(super) fn parse(value: Option<&str>) -> Sort {
        match value.map(str::trim) {
            Some("number") => Sort::Number,
            Some("oldest") => Sort::Oldest,
            Some("unread") => Sort::Unread,
            Some("room") => Sort::Room,
            Some("sender") => Sort::Sender,
            _ => Sort::Newest,
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Number => "number",
            Sort::Oldest => "oldest",
            Sort::Unread => "unread",
            Sort::Room => "room",
            Sort::Sender => "sender",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Sort::Newest => "Latest activity first",
            Sort::Number => "Mail number, newest first",
            Sort::Oldest => "Mail number, oldest first",
            Sort::Unread => "Unread first",
            Sort::Room => "Room, A to Z",
            Sort::Sender => "Sender, A to Z",
        }
    }
}

// What the grouping and the order need to know of one message.
#[derive(Debug, Clone)]
pub(super) struct Item {
    pub id: i64,
    pub reply_to: Option<i64>,
    pub room: String,
    pub author: String,
    pub unread: bool,
}

// A conversation: the indexes of its messages in the list it came from,
// oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Thread {
    pub members: Vec<usize>,
}

impl Thread {
    pub(super) fn root(&self) -> usize {
        self.members[0]
    }

    pub(super) fn latest(&self) -> usize {
        *self.members.last().unwrap_or(&self.members[0])
    }
}

// Groups messages, oldest first, into conversations: a reply joins the
// conversation of the message it answers when that message is in the list
// too, and starts its own otherwise.
pub(super) fn group(items: &[Item]) -> Vec<Thread> {
    let at: HashMap<i64, usize> = items.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
    let mut root_of: Vec<usize> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let mut root = i;
        let mut parent = item.reply_to;
        // A chain is never longer than the list; the bound stops a loop.
        let mut steps = 0;
        while let Some(p) = parent.and_then(|id| at.get(&id).copied()) {
            if p >= i || steps > items.len() {
                break;
            }
            root = root_of[p];
            parent = None;
            steps += 1;
        }
        root_of.push(root);
    }
    let mut threads: Vec<Thread> = Vec::new();
    let mut slot: HashMap<usize, usize> = HashMap::new();
    for (i, root) in root_of.iter().enumerate() {
        match slot.get(root) {
            Some(&t) => threads[t].members.push(i),
            None => {
                slot.insert(*root, threads.len());
                threads.push(Thread { members: vec![i] });
            }
        }
    }
    threads
}

// Orders conversations for the list.
pub(super) fn sort(threads: &mut [Thread], items: &[Item], by: Sort) {
    let newest = |t: &Thread| std::cmp::Reverse(items[t.latest()].id);
    match by {
        Sort::Newest => threads.sort_by_key(|t| newest(t)),
        Sort::Number => threads.sort_by_key(|t| std::cmp::Reverse(items[t.root()].id)),
        Sort::Oldest => threads.sort_by_key(|t| items[t.root()].id),
        Sort::Unread => {
            threads.sort_by_key(|t| (!t.members.iter().any(|&i| items[i].unread), newest(t)))
        }
        Sort::Room => threads.sort_by_key(|t| (items[t.root()].room.to_lowercase(), newest(t))),
        Sort::Sender => threads.sort_by_key(|t| {
            (
                items[t.root()]
                    .author
                    .trim_start_matches('@')
                    .to_lowercase(),
                newest(t),
            )
        }),
    }
}

// Markdown marks that a plain line leaves out.
fn plain_line(line: &str) -> String {
    let mut text = line.trim();
    loop {
        let before = text;
        for mark in ["#", ">", "- [ ] ", "- [x] ", "- ", "* ", "+ "] {
            if let Some(rest) = text.strip_prefix(mark) {
                text = rest.trim_start();
            }
        }
        // A numbered item: "12. text".
        let digits = text.chars().take_while(char::is_ascii_digit).count();
        if digits > 0
            && let Some(rest) = text[digits..].strip_prefix(". ")
        {
            text = rest.trim_start();
        }
        if text == before {
            break;
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' | '_' | '`' | '~' => {}
            // A link or an image keeps its text: "[text](url)".
            '!' if chars.peek() == Some(&'[') => {}
            '[' => {}
            ']' if chars.peek() == Some(&'(') => {
                for c in chars.by_ref() {
                    if c == ')' {
                        break;
                    }
                }
            }
            ']' => {}
            _ => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    if let Some(cut) = out.rfind(' ')
        && cut > max / 2
    {
        out.truncate(cut);
    }
    out.push('…');
    out
}

// A subject for a message that has none: its first line of text, plain.
pub(super) fn subject(body: &str) -> String {
    let first = lines(body).next().unwrap_or_default();
    if first.is_empty() {
        "(no text)".to_string()
    } else {
        clip(&first, 120)
    }
}

// The plain text of a message for a row: all of it, or all after its
// subject line.
pub(super) fn snippet(body: &str, skip_subject: bool) -> String {
    let rest: Vec<String> = lines(body).skip(usize::from(skip_subject)).collect();
    clip(&rest.join(" "), 220)
}

// The lines of text of a Markdown body, plain, with code fences, rules and
// tables left out.
fn lines(body: &str) -> impl Iterator<Item = String> + '_ {
    let mut fenced = false;
    let mut asking = false;
    body.lines().filter_map(move |line| {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            return None;
        }
        // A table's cells read badly run together.
        if fenced || t.starts_with('|') {
            return None;
        }
        // A question reads as its prompt, without its choices.
        if t.starts_with(":::") {
            asking = t.starts_with(":::question");
            return None;
        }
        if asking
            && (t.starts_with("- [")
                || t.starts_with("* [")
                || ["key:", "multi:", "Recommended:", "recommended:"]
                    .iter()
                    .any(|p| t.starts_with(p)))
        {
            return None;
        }
        if t.chars()
            .all(|c| matches!(c, '-' | '=' | '*' | '_' | '|' | ':' | ' '))
        {
            return None;
        }
        let plain = plain_line(t);
        (!plain.is_empty()).then_some(plain)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, reply_to: Option<i64>, room: &str, author: &str, unread: bool) -> Item {
        Item {
            id,
            reply_to,
            room: room.to_string(),
            author: author.to_string(),
            unread,
        }
    }

    #[test]
    fn replies_join_the_conversation_they_answer() {
        let items = vec![
            item(1, None, "fix", "@a", false),
            item(2, None, "docs", "@b", false),
            item(3, Some(1), "fix", "Ana", false),
            item(4, Some(3), "fix", "@a", true),
            item(5, Some(99), "docs", "@b", false),
        ];
        let threads = group(&items);
        assert_eq!(
            threads,
            vec![
                Thread {
                    members: vec![0, 2, 3]
                },
                Thread { members: vec![1] },
                Thread { members: vec![4] },
            ]
        );
    }

    #[test]
    fn conversations_sort_every_way() {
        let items = vec![
            item(1, None, "zeta", "@codex", false),
            item(2, None, "alpha", "Ana", true),
            item(3, Some(1), "zeta", "Ana", false),
            item(4, None, "mid", "@bee", false),
        ];
        let order = |by: Sort| {
            let mut threads = group(&items);
            sort(&mut threads, &items, by);
            threads
                .iter()
                .map(|t| items[t.root()].id)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(Sort::Newest), vec![4, 1, 2]);
        assert_eq!(order(Sort::Number), vec![4, 2, 1]);
        assert_eq!(order(Sort::Oldest), vec![1, 2, 4]);
        assert_eq!(order(Sort::Unread), vec![2, 4, 1]);
        assert_eq!(order(Sort::Room), vec![2, 4, 1]);
        assert_eq!(order(Sort::Sender), vec![2, 4, 1]);
        assert_eq!(Sort::parse(Some("nonsense")), Sort::Newest);
        assert_eq!(Sort::parse(Some("oldest")), Sort::Oldest);
        assert_eq!(Sort::parse(Some("number")), Sort::Number);
    }

    #[test]
    fn a_subject_is_the_first_line_of_text_without_markdown() {
        let body = "## Review request: the **plan**\n\n```rust\nfn x() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- See [the doc](https://x.example/a) and `main`\n---\n> Azat said";
        assert_eq!(subject(body), "Review request: the plan");
        assert_eq!(snippet(body, true), "See the doc and main Azat said");
        assert_eq!(subject("\n\n"), "(no text)");
        assert_eq!(subject("1. First step"), "First step");
        let long = "word ".repeat(60);
        assert!(subject(&long).ends_with('…'));
        assert!(subject(&long).chars().count() <= 121);
    }
}

// The approvals gate: which shell commands an agent runs wait for a
// person's yes on the ag server, and which secrets layers an agent uses
// only after one.
//
// The rules that count live on the ag server, where only a person changes
// them (`ag approvals rules`, or the approvals page of the web view), so an
// agent cannot loosen them by editing a file in its checkout. A project's
// ag.toml can still list rules, in the shape the server keeps them:
//
//     [approvals]
//     branches = ["main", "release/*"]
//     commands = ["terraform apply*", "kubectl delete *"]
//
//     [secrets]
//     approve = ["production"]
//
// Those only add to the server's rules, never take any away: the guard
// uses both lists together. The `[approvals]` table with no `branches` key
// protects main. A push to a protected branch, or `gh pr merge` while any
// branch is protected, is a merge; a command that matches one of the
// patterns is a step.

use crate::server::db::ApprovalKind;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use toml::Table;

// How many entries each list holds at most, and how long one may be.
const MAX_ENTRIES: usize = 100;
const MAX_ENTRY: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    // The branches that a push or a merge into waits for a yes, as globs.
    #[serde(default)]
    pub branches: Vec<String>,
    // The commands that wait for a yes, as globs over the command.
    #[serde(default)]
    pub commands: Vec<String>,
    // The secrets layers (`ag secrets run --env`) whose use by an agent
    // waits for a yes from the person who started it.
    #[serde(default)]
    pub secrets: Vec<String>,
    // A person's allowance on the server: an agent's `gh pr merge` goes
    // ahead with no yes once every check on the pull request's head commit
    // has passed and someone other than its author approved that commit in
    // a review. A project file never sets it, so an agent cannot.
    #[serde(default, skip_serializing_if = "is_false")]
    pub green_merges: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Rules {
    // The rules that a project file lists: `[approvals]` and
    // `[secrets] approve`. None listed gives empty rules.
    pub fn from_table(table: &Table) -> Rules {
        let list = |value: Option<&toml::Value>| -> Option<Vec<String>> {
            value?.as_array().map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        };
        let mut rules = Rules::default();
        if let Some(approvals) = table.get("approvals").and_then(|a| a.as_table()) {
            rules.branches =
                list(approvals.get("branches")).unwrap_or_else(|| vec!["main".to_string()]);
            rules.commands = list(approvals.get("commands")).unwrap_or_default();
        }
        rules.secrets =
            list(table.get("secrets").and_then(|s| s.get("approve"))).unwrap_or_default();
        rules.dedup()
    }

    pub fn is_empty(&self) -> bool {
        self.branches.is_empty()
            && self.commands.is_empty()
            && self.secrets.is_empty()
            && !self.green_merges
    }

    // Both rules at once: whatever either one protects stays protected.
    pub fn union(&self, other: &Rules) -> Rules {
        let join =
            |a: &[String], b: &[String]| -> Vec<String> { a.iter().chain(b).cloned().collect() };
        Rules {
            branches: join(&self.branches, &other.branches),
            commands: join(&self.commands, &other.commands),
            secrets: join(&self.secrets, &other.secrets),
            // Only the server's rules set it, so either side's counts.
            green_merges: self.green_merges || other.green_merges,
        }
        .dedup()
    }

    // What these rules hold that `other` does not.
    pub fn without(&self, other: &Rules) -> Rules {
        let keep = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|x| !b.contains(x)).cloned().collect()
        };
        Rules {
            branches: keep(&self.branches, &other.branches),
            commands: keep(&self.commands, &other.commands),
            secrets: keep(&self.secrets, &other.secrets),
            green_merges: self.green_merges && !other.green_merges,
        }
    }

    // Entries trimmed, empty ones dropped, each one once, in their order.
    pub fn dedup(self) -> Rules {
        let clean = |items: Vec<String>| -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for item in items {
                let item = item.trim().to_string();
                if !item.is_empty() && !out.contains(&item) {
                    out.push(item);
                }
            }
            out
        };
        Rules {
            branches: clean(self.branches),
            commands: clean(self.commands),
            secrets: clean(self.secrets),
            green_merges: self.green_merges,
        }
    }

    // Refuses rules that the server would not keep.
    pub fn check(&self) -> Result<()> {
        for (what, items, spaces) in [
            ("branches", &self.branches, false),
            ("commands", &self.commands, true),
            ("secrets", &self.secrets, false),
        ] {
            if items.len() > MAX_ENTRIES {
                return Err(Error::invalid(format!(
                    "approval rules hold at most {MAX_ENTRIES} {what}"
                )));
            }
            for item in items {
                let bad = item.trim().is_empty()
                    || item.len() > MAX_ENTRY
                    || item.chars().any(char::is_control)
                    || (!spaces && item.chars().any(char::is_whitespace));
                if bad {
                    return Err(Error::invalid(format!(
                        "{item:?} is not one of the approval rules' {what}: give one {} of at most {MAX_ENTRY} bytes",
                        if spaces { "line" } else { "word" }
                    )));
                }
            }
        }
        Ok(())
    }

    // Whether an agent's use of this secrets layer waits for a yes.
    pub fn guards_secrets(&self, env: &str) -> bool {
        self.secrets.iter().any(|s| s == env)
    }

    fn protects(&self, branch: &str) -> bool {
        let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
        self.branches.iter().any(|p| glob(p, branch))
    }
}

// What a command needs a yes for: the kind and the part of the command that
// asks. The first part that asks wins.
pub fn needs_yes(command: &str, current: Option<&str>, rules: &Rules) -> Option<ApprovalKind> {
    let whole = command.trim();
    if rules.commands.iter().any(|p| glob(p, whole)) {
        return Some(ApprovalKind::Step);
    }
    for part in parts(command) {
        let words = words(&part);
        let words = skip_prefix(&words);
        if words.is_empty() {
            continue;
        }
        let text = words.join(" ");
        if rules.commands.iter().any(|p| glob(p, &text)) {
            return Some(ApprovalKind::Step);
        }
        if is_merge(words, current, rules) {
            return Some(ApprovalKind::Merge);
        }
    }
    None
}

// True for a command that runs `ag approvals approve` or `deny`: an agent
// may not answer its own question, whatever its environment says.
pub fn answers_approval(command: &str) -> bool {
    parts(command).iter().any(|part| {
        let words = words(part);
        let words = skip_prefix(&words);
        let Some((first, rest)) = words.split_first() else {
            return false;
        };
        is_program(first, "ag")
            && rest.first().is_some_and(|w| w == "approvals")
            && rest
                .iter()
                .skip(1)
                .find(|w| !w.starts_with('-'))
                .is_some_and(|w| w == "approve" || w == "deny")
    })
}

// True for a command that changes approval rules (`ag approvals rules`
// with add, remove, set, clear or import): only a person does that.
pub fn changes_rules(command: &str) -> bool {
    parts(command).iter().any(|part| {
        let words = words(part);
        let words = skip_prefix(&words);
        let Some((first, rest)) = words.split_first() else {
            return false;
        };
        let mut args = rest.iter().filter(|w| !w.starts_with('-'));
        is_program(first, "ag")
            && args.next().is_some_and(|w| w == "approvals")
            && args.next().is_some_and(|w| w == "rules")
            && args.any(|w| matches!(w.as_str(), "add" | "remove" | "import"))
    })
}

fn is_merge(words: &[String], current: Option<&str>, rules: &Rules) -> bool {
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    if is_program(first, "gh") {
        let args: Vec<&str> = rest
            .iter()
            .map(String::as_str)
            .filter(|w| !w.starts_with('-'))
            .collect();
        return args.starts_with(&["pr", "merge"]) && !rules.branches.is_empty();
    }
    if !is_program(first, "git") {
        return false;
    }
    // git's own options come before the command; -C and -c take a value.
    let mut i = 0;
    while i < rest.len() && rest[i].starts_with('-') {
        if rest[i] == "-C" || rest[i] == "-c" {
            i += 1;
        }
        i += 1;
    }
    if rest.get(i).map(String::as_str) != Some("push") {
        return false;
    }
    let mut targets = Vec::new();
    let mut every = false;
    let mut takes_value = false;
    for word in &rest[i + 1..] {
        if takes_value {
            takes_value = false;
            continue;
        }
        match word.as_str() {
            "--all" | "--mirror" | "--branches" => every = true,
            "-o" | "--push-option" | "--repo" | "--receive-pack" | "--exec" => takes_value = true,
            w if w.starts_with('-') => {}
            w => targets.push(w.to_string()),
        }
    }
    if every {
        return !rules.branches.is_empty();
    }
    // The first word is the remote; the rest are refspecs.
    let refspecs: Vec<&String> = targets.iter().skip(1).collect();
    if refspecs.is_empty() {
        return current.is_some_and(|b| rules.protects(b));
    }
    refspecs.iter().any(|spec| {
        let spec = spec.trim_start_matches('+');
        let dest = match spec.split_once(':') {
            Some((_, dest)) => dest,
            None => spec,
        };
        match dest {
            "" => false,
            "HEAD" | "@" => current.is_some_and(|b| rules.protects(b)),
            dest => rules.protects(dest),
        }
    })
}

// A `gh pr merge` that may go ahead under green merges: the whole command
// is that one merge, with no wrapper or variable in front, and it does not
// skip the branch's protection with --admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhMerge {
    // The pull request as the command names it: a number, an address or a
    // branch. None picks the pull request of the current branch.
    pub select: Option<String>,
    // The repository of --repo, when given.
    pub repo: Option<String>,
    // The commit of --match-head-commit, when given.
    pub head: Option<String>,
}

pub fn gh_merge(command: &str) -> Option<GhMerge> {
    let all = parts(command);
    let [part] = all.as_slice() else {
        return None;
    };
    let words = words(part);
    let (first, rest) = words.split_first()?;
    if !is_program(first, "gh") || rest.len() < 2 || rest[0] != "pr" || rest[1] != "merge" {
        return None;
    }
    let mut merge = GhMerge {
        select: None,
        repo: None,
        head: None,
    };
    let mut args = rest[2..].iter();
    while let Some(word) = args.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (word.as_str(), None),
        };
        let mut value = || inline.clone().or_else(|| args.next().cloned());
        match flag {
            "--admin" => return None,
            "-R" | "--repo" => merge.repo = Some(value()?),
            "--match-head-commit" => merge.head = Some(value()?),
            "-b" | "--body" | "-F" | "--body-file" | "-t" | "--subject" | "-A"
            | "--author-email" => {
                value()?;
            }
            "-d" | "--delete-branch" | "-m" | "--merge" | "-r" | "--rebase" | "-s" | "--squash"
            | "--auto" | "--disable-auto" => {}
            w if w.starts_with('-') => return None,
            w if merge.select.is_none() => merge.select = Some(w.to_string()),
            _ => return None,
        }
    }
    Some(merge)
}

// Why a pull request is not yet one that an agent may merge with no yes,
// from `gh pr view --json number,state,isDraft,headRefOid,author,reviews,
// statusCheckRollup`. None when every check on its head commit has passed
// and someone other than its author approved that commit, with no one's
// latest review asking for changes.
pub fn not_green(view: &serde_json::Value) -> Option<String> {
    let head = view
        .get("headRefOid")
        .and_then(|h| h.as_str())
        .unwrap_or("");
    if head.is_empty() {
        return Some("its head commit could not be read".to_string());
    }
    if view.get("state").and_then(|s| s.as_str()) != Some("OPEN") {
        return Some("it is not open".to_string());
    }
    if view.get("isDraft").and_then(|d| d.as_bool()) != Some(false) {
        return Some("it is a draft".to_string());
    }
    let checks = view
        .get("statusCheckRollup")
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    if checks.is_empty() {
        return Some("it has no checks".to_string());
    }
    for check in &checks {
        let name = check
            .get("name")
            .or_else(|| check.get("context"))
            .and_then(|n| n.as_str())
            .unwrap_or("a check");
        let field = |key: &str| check.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let passed = if check.get("context").is_some() && check.get("conclusion").is_none() {
            field("state") == "SUCCESS"
        } else {
            field("status") == "COMPLETED"
                && matches!(field("conclusion"), "SUCCESS" | "NEUTRAL" | "SKIPPED")
        };
        if !passed {
            return Some(format!("{name} has not passed"));
        }
    }
    let author = view
        .pointer("/author/login")
        .and_then(|a| a.as_str())
        .unwrap_or("");
    // Each reviewer's latest review counts; a comment changes nothing.
    let mut latest: Vec<(String, String, String)> = Vec::new();
    for review in view
        .get("reviews")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
    {
        let who = review
            .pointer("/author/login")
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .to_string();
        let state = review.get("state").and_then(|s| s.as_str()).unwrap_or("");
        if who.is_empty() || !matches!(state, "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED") {
            continue;
        }
        let commit = review
            .pointer("/commit/oid")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        latest.retain(|(w, _, _)| *w != who);
        latest.push((who, state.to_string(), commit));
    }
    if let Some((who, _, _)) = latest.iter().find(|(_, s, _)| s == "CHANGES_REQUESTED") {
        return Some(format!("{who} asked for changes"));
    }
    let approved = latest
        .iter()
        .any(|(who, state, commit)| who != author && state == "APPROVED" && commit == head);
    if !approved {
        return Some(format!(
            "no one but its author approved its head commit {} in a review",
            &head[..head.len().min(12)]
        ));
    }
    None
}

fn is_program(word: &str, name: &str) -> bool {
    word == name || word.rsplit('/').next() == Some(name)
}

// The command's parts, split at ; && || | and new lines, outside quotes.
fn parts(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                cur.push(c);
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                cur.push(c);
            }
            (None, ';' | '\n' | '|' | '&' | '(' | ')') => {
                if matches!(c, '|' | '&') && chars.peek() == Some(&c) {
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            (None, c) => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().filter(|p| !p.trim().is_empty()).collect()
}

// The words of one part, with quotes taken off.
fn words(part: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in part.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                started = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if started || !cur.is_empty() {
        out.push(cur);
    }
    out
}

// Leaves out what runs a command without being it: variable settings and
// wrappers like env, sudo, command, time, nohup.
fn skip_prefix(words: &[String]) -> &[String] {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        let assignment = w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if assignment || matches!(w, "env" | "sudo" | "command" | "time" | "nohup" | "exec") {
            i += 1;
            continue;
        }
        if w.starts_with('-') && i > 0 {
            // An option of a wrapper, like env -u NAME or sudo -E.
            i += 1;
            if w == "-u" {
                i += 1;
            }
            continue;
        }
        break;
    }
    &words[i.min(words.len())..]
}

// * matches any run of characters, ? one character.
fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            branches: vec!["main".into(), "release/*".into()],
            commands: vec!["terraform apply*".into(), "kubectl delete *".into()],
            secrets: vec![],
            green_merges: false,
        }
    }

    fn kind(command: &str, current: Option<&str>) -> Option<ApprovalKind> {
        needs_yes(command, current, &rules())
    }

    #[test]
    fn reads_the_table() {
        let table: Table = toml::from_str(
            "[approvals]\ncommands = ['make deploy']\n[secrets]\napprove = ['production']",
        )
        .unwrap();
        let rules = Rules::from_table(&table);
        assert_eq!(rules.branches, vec!["main"]);
        assert_eq!(rules.commands, vec!["make deploy"]);
        assert_eq!(rules.secrets, vec!["production"]);
        assert!(rules.guards_secrets("production"));
        let none: Table = toml::from_str("[secrets]\nglobal = []").unwrap();
        assert!(Rules::from_table(&none).is_empty());
    }

    #[test]
    fn a_file_only_adds_to_the_servers_rules() {
        let server = Rules {
            branches: vec!["main".into()],
            commands: vec!["terraform apply*".into()],
            secrets: vec!["production".into()],
            green_merges: false,
        };
        // An agent emptied the file's lists: the server's still hold.
        let file = Rules::default();
        assert_eq!(server.union(&file), server);
        // A file that lists more adds it, once.
        let file = Rules {
            branches: vec!["main".into(), "release/*".into()],
            commands: vec![],
            secrets: vec!["staging".into()],
            green_merges: false,
        };
        let both = server.union(&file);
        assert_eq!(both.branches, vec!["main", "release/*"]);
        assert_eq!(both.secrets, vec!["production", "staging"]);
        assert_eq!(file.without(&server).branches, vec!["release/*"]);
        assert!(server.without(&both).is_empty());
    }

    #[test]
    fn checks_what_the_server_keeps() {
        let ok = Rules {
            branches: vec!["release/*".into()],
            commands: vec!["kubectl delete *".into()],
            secrets: vec!["production".into()],
            green_merges: false,
        };
        assert!(ok.check().is_ok());
        let spaced = Rules {
            branches: vec!["my branch".into()],
            ..Rules::default()
        };
        assert!(spaced.check().is_err());
        let control = Rules {
            commands: vec!["rm\u{7}".into()],
            ..Rules::default()
        };
        assert!(control.check().is_err());
    }

    #[test]
    fn no_protected_branch_no_merge() {
        let rules = Rules {
            commands: vec!["make deploy".into()],
            ..Rules::default()
        };
        assert_eq!(needs_yes("gh pr merge 3", None, &rules), None);
        assert_eq!(needs_yes("git push origin main", None, &rules), None);
        assert_eq!(
            needs_yes("make deploy", None, &rules),
            Some(ApprovalKind::Step)
        );
    }

    #[test]
    fn pushes_to_protected_branches_are_merges() {
        let merge = Some(ApprovalKind::Merge);
        assert_eq!(kind("git push origin main", Some("fix")), merge);
        assert_eq!(kind("git push origin fix:main", Some("fix")), merge);
        assert_eq!(kind("git push origin +HEAD:refs/heads/main", None), merge);
        assert_eq!(kind("git push origin release/1.2", None), merge);
        assert_eq!(kind("git push", Some("main")), merge);
        assert_eq!(kind("git push origin HEAD", Some("main")), merge);
        assert_eq!(kind("git push --all origin", Some("fix")), merge);
        assert_eq!(kind("cd repo && git -C . push -u origin main", None), merge);
        assert_eq!(kind("FOO=1 git push origin main", None), merge);
        assert_eq!(kind("gh pr merge 12 --squash", None), merge);
        assert_eq!(kind("/usr/bin/git push origin main", None), merge);
    }

    #[test]
    fn other_pushes_pass() {
        assert_eq!(kind("git push origin fix", Some("main")), None);
        assert_eq!(kind("git push -u origin HEAD", Some("fix")), None);
        assert_eq!(kind("git push", Some("fix")), None);
        assert_eq!(kind("git push", None), None);
        assert_eq!(kind("git status && git log main", Some("main")), None);
        assert_eq!(kind("echo 'git push origin main'", None), None);
        assert_eq!(kind("gh pr view 12", None), None);
        assert_eq!(kind("git push origin mainline", None), None);
    }

    #[test]
    fn listed_commands_are_steps() {
        let step = Some(ApprovalKind::Step);
        assert_eq!(kind("terraform apply -auto-approve", None), step);
        assert_eq!(kind("cd infra && terraform apply", None), step);
        assert_eq!(kind("kubectl delete pod x", None), step);
        assert_eq!(kind("terraform plan", None), None);
    }

    #[test]
    fn answering_an_approval_is_noticed() {
        assert!(answers_approval("ag approvals approve 4"));
        assert!(answers_approval(
            "env -u CLAUDE_CODE_SESSION_ID ag approvals deny 4"
        ));
        assert!(answers_approval(
            "true; /usr/local/bin/ag approvals approve --note ok 4"
        ));
        assert!(!answers_approval("ag approvals wait 4"));
        assert!(!answers_approval("ag approvals withdraw 4"));
        assert!(!answers_approval("ag approvals list"));
        assert!(!answers_approval("echo ag approvals approve"));
    }

    #[test]
    fn changing_rules_is_noticed() {
        assert!(changes_rules("ag approvals rules remove --branch main"));
        assert!(changes_rules("cd x && ag approvals rules import"));
        assert!(changes_rules(
            "AG_TOKEN=x ag approvals rules add --secret prod"
        ));
        assert!(changes_rules(
            "ag approvals rules --project demo remove --branch main"
        ));
        assert!(!changes_rules("ag approvals rules"));
        assert!(!changes_rules("ag approvals rules show"));
        assert!(!changes_rules("echo ag approvals rules remove"));
    }

    #[test]
    fn globs() {
        assert!(glob("release/*", "release/1.0"));
        assert!(glob("ma?n", "main"));
        assert!(!glob("main", "mainline"));
        assert!(glob("*", ""));
    }

    #[test]
    fn a_green_merge_is_one_plain_gh_pr_merge() {
        let m = gh_merge("gh pr merge 12 --squash --match-head-commit abc -R o/r").unwrap();
        assert_eq!(m.select.as_deref(), Some("12"));
        assert_eq!(m.repo.as_deref(), Some("o/r"));
        assert_eq!(m.head.as_deref(), Some("abc"));
        let m = gh_merge("gh pr merge --squash --subject 'x y' --match-head-commit=abc").unwrap();
        assert_eq!((m.select, m.head.as_deref()), (None, Some("abc")));
        for refused in [
            "gh pr merge 12 --admin",
            "gh pr merge 12 && git push origin main",
            "GH_REPO=o/x gh pr merge 12",
            "env gh pr merge 12",
            "gh pr merge 12 13",
            "gh pr merge 12 --unknown",
            "gh pr view 12",
            "git push origin main",
        ] {
            assert_eq!(gh_merge(refused), None, "{refused}");
        }
    }

    fn view(checks: serde_json::Value, reviews: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "number": 7, "state": "OPEN", "isDraft": false, "headRefOid": "h2",
            "author": {"login": "ana"},
            "statusCheckRollup": checks,
            "reviews": reviews,
        })
    }

    #[test]
    fn green_needs_every_check_and_a_review_of_the_head_by_someone_else() {
        let ok = serde_json::json!([
            {"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"},
            {"name": "skip", "status": "COMPLETED", "conclusion": "SKIPPED"},
            {"context": "legacy", "state": "SUCCESS"},
        ]);
        let approved = serde_json::json!([
            {"author": {"login": "bo"}, "state": "APPROVED", "commit": {"oid": "h2"}},
        ]);
        assert_eq!(not_green(&view(ok.clone(), approved.clone())), None);

        let running =
            serde_json::json!([{"name": "ci", "status": "IN_PROGRESS", "conclusion": ""}]);
        assert!(
            not_green(&view(running, approved.clone()))
                .unwrap()
                .contains("ci has not passed")
        );
        let failed =
            serde_json::json!([{"name": "ci", "status": "COMPLETED", "conclusion": "FAILURE"}]);
        assert!(not_green(&view(failed, approved.clone())).is_some());
        let pending = serde_json::json!([{"context": "legacy", "state": "PENDING"}]);
        assert!(not_green(&view(pending, approved.clone())).is_some());
        assert_eq!(
            not_green(&view(serde_json::json!([]), approved.clone())).as_deref(),
            Some("it has no checks")
        );

        let own = serde_json::json!([
            {"author": {"login": "ana"}, "state": "APPROVED", "commit": {"oid": "h2"}},
        ]);
        assert!(
            not_green(&view(ok.clone(), own))
                .unwrap()
                .contains("no one but its author")
        );
        let old = serde_json::json!([
            {"author": {"login": "bo"}, "state": "APPROVED", "commit": {"oid": "h1"}},
        ]);
        assert!(not_green(&view(ok.clone(), old)).is_some());
        let changed_mind = serde_json::json!([
            {"author": {"login": "bo"}, "state": "APPROVED", "commit": {"oid": "h2"}},
            {"author": {"login": "bo"}, "state": "DISMISSED", "commit": {"oid": "h2"}},
        ]);
        assert!(not_green(&view(ok.clone(), changed_mind)).is_some());
        let blocked = serde_json::json!([
            {"author": {"login": "bo"}, "state": "APPROVED", "commit": {"oid": "h2"}},
            {"author": {"login": "cy"}, "state": "CHANGES_REQUESTED", "commit": {"oid": "h1"}},
        ]);
        assert!(
            not_green(&view(ok.clone(), blocked))
                .unwrap()
                .contains("cy asked for changes")
        );
        let mut draft = view(ok, approved);
        draft["isDraft"] = serde_json::json!(true);
        assert!(not_green(&draft).is_some());
    }

    #[test]
    fn a_project_file_never_turns_on_green_merges() {
        let table: Table =
            toml::from_str("[approvals]\ngreen_merges = true\nbranches = ['main']").unwrap();
        assert!(!Rules::from_table(&table).green_merges);
        let server = Rules {
            green_merges: true,
            ..Rules::default()
        };
        assert!(Rules::from_table(&table).union(&server).green_merges);
        assert!(!server.is_empty());
    }
}

// The approvals gate: which shell commands an agent runs wait for a
// person's yes on the ag server. A project opts in with an `[approvals]`
// table in its ag.toml:
//
//     [approvals]
//     branches = ["main", "release/*"]
//     commands = ["terraform apply*", "kubectl delete *"]
//
// A push to a listed branch, or `gh pr merge`, is a merge; a command that
// matches one of the patterns is a step. The table with no `branches` key
// protects main. A project without the table asks for nothing here.

use crate::server::db::ApprovalKind;
use toml::Table;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub branches: Vec<String>,
    pub commands: Vec<String>,
}

impl Rules {
    pub fn from_table(table: &Table) -> Option<Rules> {
        let approvals = table.get("approvals")?.as_table()?;
        let list = |key: &str| -> Option<Vec<String>> {
            approvals.get(key)?.as_array().map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        };
        Some(Rules {
            branches: list("branches").unwrap_or_else(|| vec!["main".to_string()]),
            commands: list("commands").unwrap_or_default(),
        })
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
        return args.starts_with(&["pr", "merge"]);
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
        }
    }

    fn kind(command: &str, current: Option<&str>) -> Option<ApprovalKind> {
        needs_yes(command, current, &rules())
    }

    #[test]
    fn reads_the_table() {
        let table: Table = toml::from_str("[approvals]\ncommands = ['make deploy']").unwrap();
        let rules = Rules::from_table(&table).unwrap();
        assert_eq!(rules.branches, vec!["main"]);
        assert_eq!(rules.commands, vec!["make deploy"]);
        let none: Table = toml::from_str("[secrets]\nglobal = []").unwrap();
        assert!(Rules::from_table(&none).is_none());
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
        assert!(!answers_approval("ag approvals list"));
        assert!(!answers_approval("echo ag approvals approve"));
    }

    #[test]
    fn globs() {
        assert!(glob("release/*", "release/1.0"));
        assert!(glob("ma?n", "main"));
        assert!(!glob("main", "mainline"));
        assert!(glob("*", ""));
    }
}

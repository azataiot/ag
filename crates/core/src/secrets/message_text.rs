// Finds the prose in a shell call that only sends a message: a mail, a commit
// message or the text of a pull request, given on stdin as a heredoc that the
// shell does not expand. The whole call must have one known shape. Anything
// else has no message text, and the guard reads it as a command.

// How a command takes its text from stdin.
enum Stdin {
    // The last word is a lone dash.
    Dash,
    // One of these options, with a dash as its value.
    Option(&'static [&'static str]),
}

enum Number {
    None,
    Optional,
    Required,
}

// The words of one command. An option that is not here is unknown.
struct Form {
    name: &'static [&'static str],
    number: Number,
    values: &'static [&'static str],
    flags: &'static [&'static str],
    // One of these must be there: without it the command asks for it.
    required: &'static [&'static str],
    stdin: Stdin,
}

const BODY_FILE: Stdin = Stdin::Option(&["--body-file", "-F"]);

const FORMS: [Form; 7] = [
    Form {
        name: &["ag", "mail", "send"],
        number: Number::None,
        values: &[
            "--to",
            "--room",
            "--channel",
            "--done-when",
            "--cite",
            "--project",
        ],
        flags: &["--task"],
        required: &[],
        stdin: Stdin::Dash,
    },
    Form {
        name: &["ag", "mail", "reply"],
        number: Number::Required,
        values: &["--to", "--project"],
        flags: &[],
        required: &[],
        stdin: Stdin::Dash,
    },
    Form {
        name: &["ag", "mail", "forward"],
        number: Number::Required,
        values: &["--to", "--room", "--channel", "--project"],
        flags: &[],
        required: &[],
        stdin: Stdin::Dash,
    },
    Form {
        name: &["git", "commit"],
        number: Number::None,
        values: &[],
        flags: &["-q"],
        required: &[],
        stdin: Stdin::Option(&["-F"]),
    },
    Form {
        name: &["gh", "pr", "create"],
        number: Number::None,
        values: &["--title", "-t", "--base", "-B", "--head", "-H"],
        flags: &["--draft", "-d"],
        required: &["--title", "-t"],
        stdin: BODY_FILE,
    },
    Form {
        name: &["gh", "pr", "edit"],
        number: Number::Optional,
        values: &["--title", "-t", "--base", "-B"],
        flags: &[],
        required: &[],
        stdin: BODY_FILE,
    },
    Form {
        name: &["gh", "pr", "comment"],
        number: Number::Optional,
        values: &[],
        flags: &[],
        required: &[],
        stdin: BODY_FILE,
    },
];

struct Token {
    text: String,
    quoted: bool,
}

impl Token {
    fn is(&self, word: &str) -> bool {
        !self.quoted && self.text == word
    }

    fn is_one_of(&self, words: &[&str]) -> bool {
        words.iter().any(|word| self.is(word))
    }

    // A value that no command can take for an option.
    fn is_value(&self) -> bool {
        !self.text.is_empty() && !self.text.starts_with(['-', '+'])
    }

    fn is_number(&self) -> bool {
        !self.quoted && !self.text.is_empty() && self.text.chars().all(|c| c.is_ascii_digit())
    }
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

// The letters that mean themselves in every place of a shell word.
fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_./:@+,-".contains(c)
}

fn is_quoted_plain(c: char, quote: char) -> bool {
    c != '\n' && c != quote && (quote == '\'' || !"$`\\!".contains(c))
}

// Where the message text of this command starts, in characters. It goes on to
// the end of the command. None when the command is anything but one message.
pub(super) fn starts_at(command: &str) -> Option<usize> {
    if command
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return None;
    }
    let chars: Vec<char> = command.chars().collect();
    let mut words: Vec<Token> = Vec::new();
    let mut moved = false;
    let mut i = 0;
    loop {
        match *chars.get(i)? {
            c if is_blank(c) => i += 1,
            c @ ('\n' | ';' | '&') => {
                let two = chars.get(i + 1) == Some(&'&');
                if moved || !is_cd(&words) || (c == '&' && !two) {
                    return None;
                }
                moved = true;
                words.clear();
                i += if c == '&' { 2 } else { 1 };
                while chars.get(i).is_some_and(|&c| is_blank(c) || c == '\n') {
                    i += 1;
                }
            }
            '<' => {
                let start = heredoc(&chars, i)?;
                return is_message(&words).then_some(start);
            }
            _ => {
                let (token, next) = token(&chars, i)?;
                words.push(token);
                i = next;
            }
        }
    }
}

fn is_cd(words: &[Token]) -> bool {
    matches!(words, [cd, dir] if cd.is("cd") && !dir.quoted && dir.is_value())
}

// The word at `i`: all plain, or all inside one pair of quotes in which the
// shell expands nothing.
fn token(chars: &[char], i: usize) -> Option<(Token, usize)> {
    let quote = chars[i];
    let quoted = quote == '\'' || quote == '"';
    let from = if quoted { i + 1 } else { i };
    let mut to = from;
    if !quoted && quote == '~' {
        (chars.get(i + 1) == Some(&'/')).then_some(())?;
        to += 1;
    }
    while chars.get(to).is_some_and(|&c| {
        if quoted {
            is_quoted_plain(c, quote)
        } else {
            is_plain(c)
        }
    }) {
        to += 1;
    }
    let next = if quoted { to + 1 } else { to };
    if quoted && chars.get(to) != Some(&quote) || next == i {
        return None;
    }
    let after = *chars.get(next)?;
    let ends = is_blank(after) || (!quoted && matches!(after, '\n' | ';' | '&'));
    let text = chars[from..to].iter().collect();
    ends.then_some((Token { text, quoted }, next))
}

// Reads `<<'WORD'` at `i`, the text, and the line that ends it, with nothing
// behind either. Returns where the text starts.
fn heredoc(chars: &[char], i: usize) -> Option<usize> {
    let rest = chars[i..].strip_prefix(&['<', '<', '\''])?;
    let len = rest.iter().position(|&c| c == '\'')?;
    let word = &rest[..len];
    if word.is_empty() || !word.iter().all(|&c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let mut start = i + 3 + len + 1;
    while chars.get(start).is_some_and(|&c| is_blank(c)) {
        start += 1;
    }
    (chars.get(start) == Some(&'\n')).then_some(())?;
    start += 1;
    let mut lines = chars[start..].split(|&c| c == '\n');
    lines.by_ref().find(|line| *line == word)?;
    lines
        .all(|line| line.iter().all(|&c| is_blank(c)))
        .then_some(start)
}

fn is_message(words: &[Token]) -> bool {
    FORMS.iter().any(|form| fits(form, words))
}

fn fits(form: &Form, words: &[Token]) -> bool {
    let Some((name, args)) = words.split_at_checked(form.name.len()) else {
        return false;
    };
    if !name.iter().zip(form.name).all(|(word, name)| word.is(name)) {
        return false;
    }
    let mut numbers = 0;
    let mut from_stdin = 0;
    let mut required = form.required.is_empty();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg.is_one_of(form.flags) {
            continue;
        }
        if arg.is_one_of(form.values) {
            if !args.next().is_some_and(Token::is_value) {
                return false;
            }
            required |= arg.is_one_of(form.required);
        } else if arg.is_number() && from_stdin == 0 {
            numbers += 1;
        } else {
            let dash = match form.stdin {
                Stdin::Dash => Some(arg),
                Stdin::Option(names) if arg.is_one_of(names) => args.next(),
                Stdin::Option(_) => None,
            };
            if !dash.is_some_and(|word| word.is("-")) {
                return false;
            }
            from_stdin += 1;
        }
    }
    let number = match form.number {
        Number::None => numbers == 0,
        Number::Optional => numbers <= 1,
        Number::Required => numbers == 1,
    };
    number && required && from_stdin == 1
}

#[cfg(test)]
mod tests {
    use super::starts_at;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    #[test]
    fn the_text_starts_behind_the_first_line_of_the_heredoc() {
        for (head, text) in [
            ("git commit -F - <<'E'\n", "a\nE"),
            (
                "cd ~/a/b\ngit commit -F - <<'END_1' \t\n",
                "\u{e9}\n E\nEND_1\n\n \t\n",
            ),
            ("cd a &&\n  ag mail reply 1 - <<'E'\n", "E"),
        ] {
            let command = format!("{head}{text}");
            assert_eq!(starts_at(&command), Some(head.chars().count()), "{command}");
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    const CALLS: [&str; 5] = [
        "cd .\nag mail send --to @alpha --done-when 'a b' - <<'E'\n",
        "cd . && git commit -q -F - <<'E'\n",
        "cd .; gh pr create --title \"a b\" --body-file - <<'E'\n",
        "gh pr edit 12 --title 'a b' -F - <<'E'\n",
        "ag mail reply 12 - <<'E'\n",
    ];
    const PIECES: [&str; 36] = [
        " ", "\t", "\n", ";", "&", "&&", "|", "||", "'", "\"", "\\", "#", "=", "~", "*", "!", "(",
        ")", "{", "}", "$", "<", ">", "-", "spy", "\nspy\n", ";spy;", "$(spy)", "`spy`", "|spy|",
        "&spy&", ">x ", "\nE\n", "\nE", "<<'E'", "<(spy)",
    ];

    // Real shells run each changed call that still counts as a message, with
    // stand-ins for the three commands. Only one of them may run, one time,
    // and it must get the whole text.
    #[test]
    fn a_shell_hands_the_text_to_one_command_and_runs_nothing_else() {
        let root = std::env::temp_dir().join(format!("message-{}", crate::fs_util::unique_tag()));
        let [bin, log, work] = ["bin", "log", "work"].map(|name| root.join(name));
        for dir in [&bin, &log, &work] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for (name, body) in [
            ("ag", "echo run >> \"$LOG/calls\"; /bin/cat > \"$LOG/text\""),
            ("spy", "echo run >> \"$LOG/spy\""),
        ] {
            let file = bin.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        for name in ["git", "gh"] {
            std::fs::copy(bin.join("ag"), bin.join(name)).unwrap();
        }
        let shells: Vec<&str> = ["/bin/sh", "/bin/bash", "/bin/zsh"]
            .into_iter()
            .filter(|shell| Path::new(shell).exists())
            .collect();
        let tries = std::env::var("AG_TEST_MESSAGE_CALLS").map_or(400, |n| n.parse().unwrap());
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..tries {
            let call = CALLS[rng.below(CALLS.len())];
            let mut chars: Vec<char> = format!("{call}one $(spy) `spy`\nit's \"two\nE")
                .chars()
                .collect();
            for _ in 0..=rng.below(2) {
                let at = rng.below(chars.len() + 1);
                let cut = rng.below(3).min(chars.len() - at);
                let piece = PIECES[rng.below(PIECES.len())];
                chars.splice(at..at + cut, piece.chars());
            }
            let command: String = chars.iter().collect();
            let Some(start) = starts_at(&command) else {
                continue;
            };
            if !seen.insert(command.clone()) {
                continue;
            }
            let rest: String = chars[start..].iter().collect();
            let text: String = rest
                .split_inclusive('\n')
                .take_while(|line| line.trim_end_matches('\n') != "E")
                .collect();
            for shell in &shells {
                let mut run = Command::new(shell);
                if shell.ends_with("zsh") {
                    run.arg("-f");
                }
                run.args(["-c", &command])
                    .current_dir(&work)
                    .env_clear()
                    .env("PATH", &bin)
                    .env("HOME", &work)
                    .env("LOG", &log)
                    .stdin(Stdio::null())
                    .output()
                    .unwrap();
                let read = |name: &str| std::fs::read_to_string(log.join(name)).unwrap_or_default();
                assert_eq!(read("spy"), "", "{shell}: {command}");
                assert_eq!(
                    std::fs::read_dir(&work).unwrap().count(),
                    0,
                    "{shell}: {command}"
                );
                // A folder that is not there, or an option without its value,
                // can stop the call. Then nothing reads the text.
                if !read("calls").is_empty() {
                    assert_eq!(read("calls"), "run\n", "{shell}: {command}");
                    assert_eq!(read("text"), text, "{shell}: {command}");
                }
                for name in ["calls", "text"] {
                    let _ = std::fs::remove_file(log.join(name));
                }
            }
        }
        println!("{} calls in {} shells", seen.len(), shells.len());
        assert!(seen.len() * 10 > tries, "only {} calls", seen.len());
        let _ = std::fs::remove_dir_all(&root);
    }
}

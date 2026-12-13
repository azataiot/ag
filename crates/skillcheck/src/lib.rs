// Checks a skill's SKILL.md: its frontmatter block, its name and its
// description. Agents decide when to use a skill from the description alone,
// so a skill whose frontmatter they cannot read is linked everywhere and
// never used, and nobody is told.
//
// The same code runs on the ag server before it stores a skill, in the CLI
// (`ag skills check`), and in the browser editor as WebAssembly, so the three
// always agree. It has no dependencies, which keeps the wasm small.

use std::fmt::Write as _;

// The limits that Claude and the open skills format set.
pub const MAX_NAME: usize = 64;
pub const MAX_DESCRIPTION: usize = 1024;
pub const MAX_COMPATIBILITY: usize = 500;
// Past this many lines, agents read SKILL.md less well: detail belongs in
// other files of the skill.
pub const LONG_BODY: usize = 500;
// A description shorter than this rarely says when to use the skill.
pub const SHORT_DESCRIPTION: usize = 20;

// The fields agents read. Anything else is kept, and noted.
const KNOWN: [&str; 19] = [
    "name",
    "description",
    "license",
    "compatibility",
    "metadata",
    "allowed-tools",
    "argument-hint",
    "disable-model-invocation",
    "user-invocable",
    "when_to_use",
    "model",
    "effort",
    "context",
    "agent",
    "hooks",
    "paths",
    "shell",
    "version",
    "mode",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    // The skill cannot be stored until this is fixed.
    Error,
    // The skill works, but an agent may use it badly or not at all.
    Warning,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub level: Level,
    // The line of SKILL.md it is about, counted from 1.
    pub line: usize,
    // The frontmatter field it is about, if one.
    pub field: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub name: Option<String>,
    pub description: Option<String>,
    pub problems: Vec<Problem>,
}

impl Report {
    // Whether the skill may be stored: no error, warnings allowed.
    pub fn ok(&self) -> bool {
        !self.problems.iter().any(|p| p.level == Level::Error)
    }

    pub fn errors(&self) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(|p| p.level == Level::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(|p| p.level == Level::Warning)
    }

    fn push(&mut self, level: Level, line: usize, field: Option<&str>, message: impl Into<String>) {
        self.problems.push(Problem {
            level,
            line,
            field: field.map(str::to_string),
            message: message.into(),
        });
    }

    // One line per problem, as the CLI and the server's errors show them:
    // "SKILL.md:3: error: ...".
    pub fn lines(&self, file: &str) -> Vec<String> {
        self.problems
            .iter()
            .map(|p| format!("{file}:{}: {}: {}", p.line, p.level.as_str(), p.message))
            .collect()
    }

    // The report as JSON, for the browser. Written by hand, so the crate
    // needs no serializer.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"ok\":");
        out.push_str(if self.ok() { "true" } else { "false" });
        out.push_str(",\"name\":");
        json_option(&mut out, self.name.as_deref());
        out.push_str(",\"description\":");
        json_option(&mut out, self.description.as_deref());
        out.push_str(",\"problems\":[");
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"level\":\"{}\",\"line\":{},\"field\":",
                p.level.as_str(),
                p.line
            );
            json_option(&mut out, p.field.as_deref());
            out.push_str(",\"message\":");
            json_string(&mut out, &p.message);
            out.push('}');
        }
        out.push_str("]}");
        out
    }
}

fn json_option(out: &mut String, value: Option<&str>) {
    match value {
        Some(v) => json_string(out, v),
        None => out.push_str("null"),
    }
}

fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            // Keeps the JSON safe inside an HTML script block.
            '<' => out.push_str("\\u003c"),
            c => out.push(c),
        }
    }
    out.push('"');
}

// Why a skill name is not valid, or None when it is. Skill names are what
// agents call skills by, and the folder that holds the skill has the same
// name: lowercase letters, digits and single hyphens, at most 64 characters.
pub fn name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("a skill needs a name".to_string());
    }
    if name.chars().count() > MAX_NAME {
        return Some(format!("a skill name has at most {MAX_NAME} characters"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Some(format!(
            "the name {name:?} may hold only lowercase letters, digits and hyphens"
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Some(format!(
            "the name {name:?} may not start or end with a hyphen"
        ));
    }
    if name.contains("--") {
        return Some(format!(
            "the name {name:?} may not hold two hyphens in a row"
        ));
    }
    None
}

// A field's value, where it starts, and whether it was a plain mapping
// rather than text.
struct Field {
    key: String,
    value: String,
    line: usize,
    mapping: bool,
}

// Checks SKILL.md. `folder` is the name of the folder that holds it, when
// known: the skill's name must match it.
pub fn check(text: &str, folder: Option<&str>) -> Report {
    let mut report = Report::default();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();

    if lines.first().map(|l| l.trim_end()) != Some("---") {
        report.push(
            Level::Error,
            1,
            None,
            "SKILL.md must start with a frontmatter block: a line `---`, then \
             `name:` and `description:`, then `---`",
        );
        if let Some(folder) = folder {
            folder_check(&mut report, folder);
        }
        return report;
    }
    let Some(end) = lines
        .iter()
        .skip(1)
        .position(|l| matches!(l.trim_end(), "---" | "..."))
        .map(|i| i + 1)
    else {
        report.push(
            Level::Error,
            1,
            None,
            "the frontmatter block is not closed: add a line `---` after its fields",
        );
        return report;
    };

    let fields = parse(&lines[1..end], 2, &mut report);
    let find = |key: &str| fields.iter().find(|f| f.key == key);

    // The name.
    match find("name") {
        None => report.push(
            Level::Error,
            1,
            Some("name"),
            "the frontmatter has no `name:`: add the skill's name",
        ),
        Some(f) if f.mapping => report.push(
            Level::Error,
            f.line,
            Some("name"),
            "`name:` must be text, the skill's name",
        ),
        Some(f) => {
            let name = f.value.trim();
            report.name = Some(name.to_string());
            if let Some(problem) = name_problem(name) {
                report.push(Level::Error, f.line, Some("name"), problem);
            } else if let Some(folder) = folder
                && folder != name
            {
                report.push(
                    Level::Error,
                    f.line,
                    Some("name"),
                    format!(
                        "the name is {name:?} but the skill's folder is {folder:?}: \
                             they must match"
                    ),
                );
            }
            if name.contains("anthropic") || name.contains("claude") {
                report.push(
                    Level::Warning,
                    f.line,
                    Some("name"),
                    "names with \"anthropic\" or \"claude\" are reserved: Claude's API \
                     refuses them",
                );
            }
        }
    }
    if report.name.is_none()
        && let Some(folder) = folder
    {
        folder_check(&mut report, folder);
    }

    // The description.
    match find("description") {
        None => report.push(
            Level::Error,
            1,
            Some("description"),
            "the frontmatter has no `description:`: say what the skill does and \
             when an agent should use it",
        ),
        Some(f) if f.mapping => report.push(
            Level::Error,
            f.line,
            Some("description"),
            "`description:` must be text",
        ),
        Some(f) => {
            let description = f.value.trim();
            report.description = Some(description.to_string());
            let count = description.chars().count();
            if count == 0 {
                report.push(
                    Level::Error,
                    f.line,
                    Some("description"),
                    "the description is empty: say what the skill does and when an \
                     agent should use it",
                );
            } else if count > MAX_DESCRIPTION {
                report.push(
                    Level::Error,
                    f.line,
                    Some("description"),
                    format!(
                        "the description has {count} characters, more than the \
                         {MAX_DESCRIPTION} that agents read"
                    ),
                );
            } else if count < SHORT_DESCRIPTION {
                report.push(
                    Level::Warning,
                    f.line,
                    Some("description"),
                    "the description is very short: agents pick a skill by it, so say \
                     what it does and when to use it",
                );
            }
            if has_tag(description) {
                report.push(
                    Level::Error,
                    f.line,
                    Some("description"),
                    "the description may not hold XML tags such as <example>",
                );
            }
        }
    }

    if let Some(f) = find("compatibility")
        && f.value.chars().count() > MAX_COMPATIBILITY
    {
        report.push(
            Level::Error,
            f.line,
            Some("compatibility"),
            format!("`compatibility:` has at most {MAX_COMPATIBILITY} characters"),
        );
    }

    for f in &fields {
        if !KNOWN.contains(&f.key.as_str()) {
            report.push(
                Level::Warning,
                f.line,
                Some(&f.key),
                format!("`{}:` is not a field that agents read", f.key),
            );
        }
    }

    // The instructions under the frontmatter.
    let body = &lines[end + 1..];
    if body.iter().all(|l| l.trim().is_empty()) {
        report.push(
            Level::Warning,
            end + 1,
            None,
            "the skill has no instructions under its frontmatter",
        );
    } else if body.len() > LONG_BODY {
        report.push(
            Level::Warning,
            end + 2,
            None,
            format!(
                "SKILL.md has {} lines of instructions: keep it under {LONG_BODY} and \
                 move detail into other files of the skill",
                body.len()
            ),
        );
    }
    report
}

fn folder_check(report: &mut Report, folder: &str) {
    if let Some(problem) = name_problem(folder) {
        report.push(
            Level::Error,
            1,
            Some("name"),
            format!("the skill's folder: {problem}"),
        );
    }
}

// Whether text holds something that reads as an XML or HTML tag.
fn has_tag(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().any(|(i, &b)| {
        if b != b'<' {
            return false;
        }
        let rest = &bytes[i + 1..];
        let rest = rest.strip_prefix(b"/").unwrap_or(rest);
        let starts_word = rest.first().is_some_and(|c| c.is_ascii_alphabetic());
        starts_word && rest.iter().take(64).any(|&c| c == b'>')
    })
}

// The top-level fields of the frontmatter. This reads the part of YAML that
// skills use: `key: value` lines, quoted values, `|` and `>` blocks, plain
// values that go on over indented lines, and nested blocks (such as
// `metadata:`), which are kept as mappings without being read.
fn parse(lines: &[&str], first_line: usize, report: &mut Report) -> Vec<Field> {
    let mut fields: Vec<Field> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let number = first_line + i;
        i += 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            report.push(
                Level::Error,
                number,
                None,
                "this indented line does not belong to a field",
            );
            continue;
        }
        let Some((key, rest)) = split_key(line) else {
            report.push(
                Level::Error,
                number,
                None,
                format!("line {number} is not a `field: value` line"),
            );
            continue;
        };
        // The indented lines that go with this field.
        let mut more = Vec::new();
        while i < lines.len() {
            let next = lines[i];
            if next.trim().is_empty() || next.starts_with(' ') || next.starts_with('\t') {
                more.push(next);
                i += 1;
            } else {
                break;
            }
        }
        while more.last().is_some_and(|l| l.trim().is_empty()) {
            more.pop();
        }
        if fields.iter().any(|f| f.key == key) {
            report.push(
                Level::Error,
                number,
                Some(key),
                format!("`{key}:` is given twice"),
            );
            continue;
        }
        let rest = strip_comment(rest.trim());
        let (value, mapping) = match rest.chars().next() {
            None if more.is_empty() => (String::new(), false),
            None => {
                let mapping = more.iter().find(|l| !l.trim().is_empty()).is_some_and(|l| {
                    split_key(l.trim_start()).is_some() || l.trim_start().starts_with("- ")
                });
                if mapping {
                    (String::new(), true)
                } else {
                    (fold(&more), false)
                }
            }
            Some('|') | Some('>') => (block(rest, &more), false),
            Some(q @ ('"' | '\'')) => match quoted(rest, &more, q) {
                Some(v) => (v, false),
                None => {
                    report.push(
                        Level::Error,
                        number,
                        Some(key),
                        format!("the value of `{key}:` opens a quote that never closes"),
                    );
                    (String::new(), false)
                }
            },
            Some('[') | Some('{') => (rest.to_string(), true),
            Some(_) => {
                let mut all = vec![rest];
                all.extend(more.iter().copied());
                (fold(&all), false)
            }
        };
        fields.push(Field {
            key: key.to_string(),
            value,
            line: number,
            mapping,
        });
    }
    fields
}

// `key: rest`, where the key is a plain word.
fn split_key(line: &str) -> Option<(&str, &str)> {
    let colon = line.find(':')?;
    let key = &line[..colon];
    let rest = &line[colon + 1..];
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    (plain && (rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')))
        .then_some((key, rest))
}

// A plain value ends where ` #` starts a comment.
fn strip_comment(value: &str) -> &str {
    if value.starts_with('"') || value.starts_with('\'') {
        return value;
    }
    match value.find(" #") {
        Some(at) => value[..at].trim_end(),
        None => value,
    }
}

// Plain lines folded into one, as YAML reads them.
fn fold(lines: &[&str]) -> String {
    let mut out = String::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push(' ');
        }
        out.push_str(line);
    }
    out.trim().to_string()
}

// A `|` or `>` block: kept line for line, or folded.
fn block(header: &str, lines: &[&str]) -> String {
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let body: Vec<&str> = lines
        .iter()
        .map(|l| if l.len() >= indent { &l[indent..] } else { "" })
        .collect();
    if header.starts_with('|') {
        body.join("\n").trim_end().to_string()
    } else {
        fold(&body)
    }
}

// A quoted value, maybe over several lines. None when the quote never
// closes.
fn quoted(first: &str, more: &[&str], quote: char) -> Option<String> {
    let mut source = first[1..].to_string();
    let mut rest = more.iter();
    loop {
        if let Some(value) = unquote(&source, quote) {
            return Some(value);
        }
        let next = rest.next()?;
        source.push(' ');
        source.push_str(next.trim());
    }
}

fn unquote(source: &str, quote: char) -> Option<String> {
    let mut out = String::new();
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c == quote {
            if quote == '\'' && chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
                continue;
            }
            return Some(out);
        }
        if quote == '"' && c == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            continue;
        }
        out.push(c);
    }
    None
}

// The checker for the browser: the page copies SKILL.md and the folder name
// into memory that `alloc` hands out, calls `check`, and reads the report as
// JSON from the pointer and length that it returns, packed in one number.
#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::alloc::{Layout, alloc as raw_alloc, dealloc as raw_dealloc};

    #[unsafe(no_mangle)]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        let layout = Layout::from_size_align(len.max(1), 1).unwrap();
        // SAFETY: the layout is never zero-sized.
        unsafe { raw_alloc(layout) }
    }

    /// # Safety
    /// `ptr` and `len` must come from one call of `alloc`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
        let layout = Layout::from_size_align(len.max(1), 1).unwrap();
        // SAFETY: the caller passes what alloc returned, with its length.
        unsafe { raw_dealloc(ptr, layout) }
    }

    /// # Safety
    /// Each pointer and length must name memory from `alloc` that holds
    /// that many bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn check(
        text: *const u8,
        text_len: usize,
        folder: *const u8,
        folder_len: usize,
    ) -> u64 {
        // SAFETY: the caller hands memory it filled through alloc.
        let text = unsafe { std::slice::from_raw_parts(text, text_len) };
        let folder = unsafe { std::slice::from_raw_parts(folder, folder_len) };
        let text = String::from_utf8_lossy(text);
        let folder = std::str::from_utf8(folder).ok().filter(|f| !f.is_empty());
        let json = super::check(&text, folder).to_json().into_bytes();
        let len = json.len();
        let ptr = alloc(len);
        // SAFETY: ptr holds len bytes, just allocated.
        unsafe { std::ptr::copy_nonoverlapping(json.as_ptr(), ptr, len) };
        ((ptr as u64) << 32) | len as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(report: &Report) -> Vec<&str> {
        report.errors().map(|p| p.message.as_str()).collect()
    }

    const GOOD: &str = "---\nname: review\ndescription: Reviews a diff for bugs. Use when the user asks for a code review.\n---\n\n# Review\n\nRead the diff.\n";

    #[test]
    fn a_good_skill_passes() {
        let report = check(GOOD, Some("review"));
        assert!(report.ok(), "{:?}", report.problems);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.name.as_deref(), Some("review"));
        assert!(report.description.unwrap().starts_with("Reviews a diff"));
    }

    #[test]
    fn a_missing_frontmatter_is_an_error() {
        let report = check("# Review\n", Some("review"));
        assert!(!report.ok());
        assert_eq!(report.problems[0].line, 1);
        let report = check("---\nname: review\n", None);
        assert!(errors(&report)[0].contains("not closed"));
    }

    #[test]
    fn the_name_must_match_the_folder_and_its_rules() {
        let report = check(GOOD, Some("other"));
        assert!(errors(&report)[0].contains("must match"));
        for bad in ["Review", "-review", "re--view", "re_view", &"a".repeat(65)] {
            let text = GOOD.replace("name: review", &format!("name: {bad}"));
            assert!(!check(&text, None).ok(), "{bad}");
        }
        let report = check(&GOOD.replace("name: review\n", ""), Some("review"));
        assert!(errors(&report)[0].contains("no `name:`"));
    }

    #[test]
    fn the_description_is_required_bounded_and_free_of_tags() {
        let report = check("---\nname: review\n---\nbody\n", None);
        assert!(errors(&report)[0].contains("no `description:`"));
        let long = format!("---\nname: a\ndescription: {}\n---\nx\n", "x".repeat(1025));
        assert!(errors(&check(&long, None))[0].contains("1025 characters"));
        let tagged =
            "---\nname: a\ndescription: Use it <example>like this</example> often.\n---\nx\n";
        assert!(errors(&check(tagged, None))[0].contains("XML tags"));
        let compare =
            "---\nname: a\ndescription: Use it when a < b and b > c in the sums.\n---\nx\n";
        assert!(check(compare, None).ok());
        let short = check("---\nname: a\ndescription: Short.\n---\nx\n", None);
        assert!(short.ok());
        assert_eq!(short.warnings().count(), 1);
    }

    #[test]
    fn yaml_forms_that_skills_use_are_read() {
        let folded = "---\nname: a\ndescription: >\n  Reviews code\n  in a diff.\nmetadata:\n  author: ana\n  version: \"1\"\nlicense: MIT # a comment\n---\nx\n";
        let report = check(folded, Some("a"));
        assert!(report.ok(), "{:?}", report.problems);
        assert_eq!(
            report.description.as_deref(),
            Some("Reviews code in a diff.")
        );
        let literal =
            "---\nname: a\ndescription: |\n  Line one is long enough.\n  Line two.\n---\nx\n";
        assert_eq!(
            check(literal, None).description.as_deref(),
            Some("Line one is long enough.\nLine two.")
        );
        let quoted_text =
            "---\nname: 'a'\ndescription: \"Says \\\"hi\\\" when the user greets you.\"\n---\nx\n";
        let report = check(quoted_text, Some("a"));
        assert_eq!(report.name.as_deref(), Some("a"));
        assert_eq!(
            report.description.as_deref(),
            Some("Says \"hi\" when the user greets you.")
        );
        let plain =
            "---\nname: a\ndescription: Reviews code\n  over two lines of plain text.\n---\nx\n";
        assert_eq!(
            check(plain, None).description.as_deref(),
            Some("Reviews code over two lines of plain text.")
        );
        let open = "---\nname: a\ndescription: \"never closed\n---\nx\n";
        assert!(errors(&check(open, None))[0].contains("never closes"));
    }

    #[test]
    fn odd_lines_and_unknown_fields_are_named() {
        let text = "---\nname: a\nname: b\ndescription: A skill that does one thing well.\nfavourite: blue\nnot a field\n---\nx\n";
        let report = check(text, None);
        let errors = errors(&report);
        assert!(errors.iter().any(|e| e.contains("given twice")));
        assert!(errors.iter().any(|e| e.contains("line 6 is not")));
        assert!(report.warnings().any(|w| w.message.contains("favourite")));
    }

    #[test]
    fn the_body_is_looked_at() {
        let empty = "---\nname: a\ndescription: A skill that does one thing well.\n---\n\n";
        assert!(
            check(empty, None)
                .warnings()
                .any(|w| w.message.contains("no instructions"))
        );
        let long = format!(
            "---\nname: a\ndescription: A skill that does one thing well.\n---\n{}",
            "line\n".repeat(501)
        );
        assert!(
            check(&long, None)
                .warnings()
                .any(|w| w.message.contains("501 lines"))
        );
    }

    #[test]
    fn crlf_and_a_bom_are_fine() {
        let text = "\u{feff}---\r\nname: review\r\ndescription: Reviews a diff for bugs when asked.\r\n---\r\nbody\r\n";
        let report = check(text, Some("review"));
        assert!(report.ok(), "{:?}", report.problems);
    }

    #[test]
    fn the_report_reads_as_json() {
        let report = check("---\nname: A\ndescription: \"<tag>\"\n---\n", None);
        let json = report.to_json();
        assert!(json.starts_with("{\"ok\":false,\"name\":\"A\""));
        assert!(json.contains("\\u003ctag>"));
        assert!(json.contains("\"level\":\"error\""));
        assert_eq!(
            Report::default().to_json(),
            "{\"ok\":true,\"name\":null,\"description\":null,\"problems\":[]}"
        );
    }

    #[test]
    fn lines_name_the_file_and_line() {
        let report = check("# no frontmatter\n", None);
        assert!(report.lines("review/SKILL.md")[0].starts_with("review/SKILL.md:1: error: "));
    }
}

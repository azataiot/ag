static CREDENTIAL_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"|(?i:AGE-SECRET-KEY-(PQ-)?1[A-Z0-9]{20,})",
        r"|[a-z][a-z0-9+.-]*://[^\s/:@]+:[^\s/@]+@",
        r"|\b(sk|rk|pk)-[A-Za-z0-9_-]{20,}",
        r"|\bgh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}",
        r"|\bxox[abprs]-[A-Za-z0-9-]{10,}",
        r"|\bAKIA[0-9A-Z]{16}\b|\bAIza[0-9A-Za-z_-]{35}",
        r"|\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.",
        r#"|(?i)"[a-z_-]*(api[_-]?key|secret|token|passw(or)?d)[a-z_-]*"\s*:\s*"[^"]{8,}""#,
        r#"|(?i)\b(api[_-]?key|secret|token|passw(or)?d)\b\s*[:=]\s*[^\s,;"'{}]{8,}"#,
    ))
    .expect("valid credential regex")
});

// The numbers of the lines that hold credential-shaped text. The text
// itself is never reported.
pub fn lines(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| CREDENTIAL_PATTERN.is_match(line))
        .map(|(n, _)| n + 1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::lines;
    use age::secrecy::ExposeSecret;

    #[test]
    fn lines_detects_standard_and_pq_age_secret_keys() {
        let standard = "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
        let pq = age::pq::Identity::generate().to_string();
        let text = format!(
            "plain line\n{standard}\nanother line\n{}\nbackup=x{}\n",
            pq.expose_secret(),
            pq.expose_secret()
        );
        assert_eq!(lines(&text), vec![2, 4, 5]);
    }

    #[test]
    fn lines_keeps_later_patterns_case_sensitive() {
        assert!(lines("akia0123456789abcdef").is_empty());
        assert!(lines("aiza0123456789abcdefghijklmnopqrstuvwxy").is_empty());
    }
}

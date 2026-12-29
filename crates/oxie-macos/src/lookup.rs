//! Text normalization helpers for native macOS Look Up (`NSView::showDefinitionForAttributedString:atPoint:`).

pub fn normalize_lookup_term(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'');
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_lookup_term() {
        assert_eq!(normalize_lookup_term("  \"algorithm,\" "), "algorithm");
        assert_eq!(normalize_lookup_term("multi\n  word."), "multi word");
        assert_eq!(normalize_lookup_term("state-of-the-art!"), "state-of-the-art");
        assert_eq!(normalize_lookup_term("don't"), "don't");
        assert_eq!(normalize_lookup_term("   ...   "), "");
    }
}

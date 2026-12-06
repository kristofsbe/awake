//! `key=value key=value` lines, used by markers, the cooldown file and STATUS replies.
//! Values never contain spaces (callers percent-encode or use plain tokens).

/// Parses `[prefix] k=v k=v …`. Tokens without `=` are ignored except that the first
/// token must equal `expect_prefix` when one is given.
pub fn parse_line<'a>(
    line: &'a str,
    expect_prefix: Option<&str>,
) -> Option<Vec<(&'a str, &'a str)>> {
    let mut toks = line.split_whitespace();
    if let Some(p) = expect_prefix
        && toks.next()? != p
    {
        return None;
    }
    Some(toks.filter_map(|t| t.split_once('=')).collect())
}

pub fn get<'a>(kv: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    kv.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

pub fn get_u64(kv: &[(&str, &str)], key: &str) -> Option<u64> {
    get(kv, key)?.parse().ok()
}

pub fn get_i64(kv: &[(&str, &str)], key: &str) -> Option<i64> {
    get(kv, key)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse() {
        let kv = parse_line("v1 a=1 b=x junk c=", Some("v1")).unwrap();
        assert_eq!(get(&kv, "a"), Some("1"));
        assert_eq!(get(&kv, "b"), Some("x"));
        assert_eq!(get(&kv, "c"), Some(""));
        assert_eq!(get_u64(&kv, "a"), Some(1));
        assert!(parse_line("v2 a=1", Some("v1")).is_none());
        assert!(parse_line("", Some("v1")).is_none());
    }
}

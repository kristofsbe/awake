//! The user agent protocol (SPEC §10): one line per message, `VERB key=value …`, values
//! percent-encoded (`%20`, `%3D`, `%25`, `%0A`, and any other byte outside printable
//! ASCII).

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Message {
    pub verb: String,
    pub kv: Vec<(String, String)>,
}

impl Message {
    pub fn new(verb: &str) -> Self {
        Message {
            verb: verb.to_string(),
            kv: Vec::new(),
        }
    }
    pub fn with(mut self, k: &str, v: impl ToString) -> Self {
        self.kv.push((k.to_string(), v.to_string()));
        self
    }
    pub fn push(&mut self, k: &str, v: impl ToString) {
        self.kv.push((k.to_string(), v.to_string()));
    }
    /// Replaces the first value of `k` (or appends it).
    pub fn set(&mut self, k: &str, v: impl ToString) {
        match self.kv.iter_mut().find(|(kk, _)| kk == k) {
            Some(e) => e.1 = v.to_string(),
            None => self.push(k, v),
        }
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.kv
            .iter()
            .find(|(kk, _)| kk == k)
            .map(|(_, v)| v.as_str())
    }
    pub fn to_line(&self) -> String {
        let mut s = self.verb.clone();
        for (k, v) in &self.kv {
            s.push(' ');
            s.push_str(&encode(k));
            s.push('=');
            s.push_str(&encode(v));
        }
        s.push('\n');
        s
    }
    pub fn parse(line: &str) -> Option<Message> {
        let line = line.trim_end_matches(['\n', '\r']);
        let mut toks = line.split(' ').filter(|t| !t.is_empty());
        let verb = toks.next()?.to_string();
        let mut kv = Vec::new();
        for t in toks {
            let (k, v) = t.split_once('=')?;
            kv.push((decode(k)?, decode(v)?));
        }
        Some(Message { verb, kv })
    }
}

pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_graphic() && b != b'%' && b != b'=' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_roundtrip() {
        for s in [
            "plain",
            "with space",
            "a=b",
            "100%",
            "line\nbreak",
            "Visual Studio Code",
            "ünïcødé",
            "",
        ] {
            assert_eq!(decode(&encode(s)).as_deref(), Some(s), "{s:?}");
            assert!(!encode(s).contains([' ', '=', '\n']));
        }
        assert_eq!(encode("a b=c%\n"), "a%20b%3Dc%25%0A");
        assert_eq!(decode("%2"), None);
        assert_eq!(decode("%ZZ"), None);
    }

    #[test]
    fn message_roundtrip() {
        let m = Message::new("START")
            .with("end", "app")
            .with("app", "Google Chrome")
            .with("lid", "off");
        let line = m.to_line();
        assert_eq!(line, "START end=app app=Google%20Chrome lid=off\n");
        assert_eq!(Message::parse(&line), Some(m));
        assert_eq!(Message::parse("STOP"), Some(Message::new("STOP")));
        assert_eq!(Message::parse("START novalue"), None);
        assert_eq!(Message::parse(""), None);
    }
}

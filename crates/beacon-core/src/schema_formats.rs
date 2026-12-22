//! Hand-written ASCII checks for the JSON Schema `format`s that
//! `assert_formats` asserts. Each follows the grammar of its RFC; no regexes,
//! no tables, no dependencies.

/// `Some(valid)` for an asserted format, `None` for any other format (which
/// always passes).
///
/// Every format except `json-pointer` is ASCII-only by its RFC grammar, so any
/// non-ASCII string is invalid for them. The checks below slice by byte
/// offset, which is only sound on ASCII text, so the guard comes first.
/// `json-pointer` (RFC 6901) allows any Unicode and is checked on bytes.
pub(crate) fn check(format: &str, s: &str) -> Option<bool> {
    let ascii = |check: fn(&str) -> bool| s.is_ascii() && check(s);
    Some(match format {
        "date" => ascii(is_date),
        "time" => ascii(is_time),
        "date-time" => ascii(is_date_time),
        "email" => ascii(is_email),
        "ipv4" => ascii(is_ipv4),
        "ipv6" => ascii(is_ipv6),
        "uuid" => ascii(is_uuid),
        "uri" => ascii(is_uri),
        "json-pointer" => is_json_pointer(s),
        _ => return None,
    })
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// RFC 3339 `full-date`: `YYYY-MM-DD` with a real day of the month.
fn is_date(s: &str) -> bool {
    if !s.is_ascii() {
        return false;
    }
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (digits(&s[..4]), digits(&s[5..7]), digits(&s[8..])) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// RFC 3339 `full-time`: `HH:MM:SS[.frac]` then `Z` or `±HH:MM`. A leap
/// second (`:60`) is valid only at 23:59 UTC.
fn is_time(s: &str) -> bool {
    // Slices below are only sound on ASCII text.
    if !s.is_ascii() {
        return false;
    }
    let b = s.as_bytes();
    if b.len() < 9 || b[2] != b':' || b[5] != b':' {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (digits(&s[..2]), digits(&s[3..5]), digits(&s[6..8])) else {
        return false;
    };
    let mut rest = &s[8..];
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return false;
        }
        rest = &frac[n..];
    }
    let offset_minutes: i64 = match rest {
        "Z" | "z" => 0,
        _ => {
            let ob = rest.as_bytes();
            if ob.len() != 6 || ob[3] != b':' || !matches!(ob[0], b'+' | b'-') {
                return false;
            }
            let (Some(oh), Some(om)) = (digits(&rest[1..3]), digits(&rest[4..])) else {
                return false;
            };
            if oh > 23 || om > 59 {
                return false;
            }
            let magnitude = i64::from(oh * 60 + om);
            if ob[0] == b'+' { magnitude } else { -magnitude }
        }
    };
    if hour > 23 || minute > 59 || second > 60 {
        return false;
    }
    if second == 60 {
        let utc = (i64::from(hour * 60 + minute) - offset_minutes).rem_euclid(24 * 60);
        return utc == 23 * 60 + 59;
    }
    true
}

/// RFC 3339 `date-time`: `full-date "T" full-time` (`T` in either case).
fn is_date_time(s: &str) -> bool {
    s.len() > 11 && s.is_char_boundary(10) && {
        let (date, rest) = s.split_at(10);
        (rest.starts_with('T') || rest.starts_with('t')) && is_date(date) && is_time(&rest[1..])
    }
}

/// RFC 5321 mailbox: a dot-atom or quoted-string local part, `@`, then a
/// hostname or an address literal (`[1.2.3.4]`, `[IPv6:...]`).
fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.rsplit_once('@') else {
        return false;
    };
    let local_ok = if local.len() >= 2 && local.starts_with('"') && local.ends_with('"') {
        let inner = &local.as_bytes()[1..local.len() - 1];
        let mut escaped = false;
        inner.iter().all(|&c| {
            let ok = (0x20..=0x7e).contains(&c) && (escaped || c != b'"');
            escaped = !escaped && c == b'\\';
            ok
        }) && !escaped
    } else {
        !local.is_empty()
            && local.split('.').all(|atom| {
                !atom.is_empty()
                    && atom.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&c))
            })
    };
    if !local_ok || local.len() > 64 {
        return false;
    }
    if let Some(literal) = domain.strip_prefix('[').and_then(|d| d.strip_suffix(']')) {
        return match literal.strip_prefix("IPv6:") {
            Some(v6) => is_ipv6(v6),
            None => is_ipv4(literal),
        };
    }
    is_hostname(domain)
}

/// RFC 1123 hostname: dot-separated labels of 1-63 letters, digits and
/// hyphens, not starting or ending with a hyphen; 253 characters at most.
fn is_hostname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            let b = label.as_bytes();
            !b.is_empty()
                && b.len() <= 63
                && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
                && b[0] != b'-'
                && b[b.len() - 1] != b'-'
        })
}

/// RFC 2673 dotted quad: four decimal octets, no leading zeros.
fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| p.len() <= 3 && (p.len() == 1 || !p.starts_with('0')) && digits(p).is_some_and(|n| n <= 255))
}

/// Counts the 16-bit groups in `:`-separated `pieces` (an embedded IPv4
/// address, allowed only as the last piece, counts as two).
fn ipv6_groups(text: &str, v4_last: bool) -> Option<usize> {
    if text.is_empty() {
        return Some(0);
    }
    let pieces: Vec<&str> = text.split(':').collect();
    let mut groups = 0;
    for (i, piece) in pieces.iter().enumerate() {
        if v4_last && i == pieces.len() - 1 && piece.contains('.') {
            if !is_ipv4(piece) {
                return None;
            }
            groups += 2;
        } else if !piece.is_empty() && piece.len() <= 4 && piece.bytes().all(|c| c.is_ascii_hexdigit()) {
            groups += 1;
        } else {
            return None;
        }
    }
    Some(groups)
}

/// RFC 4291 §2.2 text form: eight groups, or fewer with one `::`, optionally
/// ending in an IPv4 address. No zone index.
fn is_ipv6(s: &str) -> bool {
    match s.find("::") {
        Some(i) => {
            let (head, tail) = (&s[..i], &s[i + 2..]);
            if tail.contains("::") {
                return false;
            }
            match (ipv6_groups(head, false), ipv6_groups(tail, true)) {
                (Some(h), Some(t)) => h + t <= 7,
                _ => false,
            }
        }
        None => ipv6_groups(s, true) == Some(8),
    }
}

/// RFC 4122 string form: `8-4-4-4-12` hex digits.
fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter()
            .enumerate()
            .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { *c == b'-' } else { c.is_ascii_hexdigit() })
}

fn is_unreserved(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~')
}

fn is_sub_delim(c: u8) -> bool {
    matches!(c, b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=')
}

/// Whether every byte of `s` is `allowed` or part of a `%XX` escape.
fn uri_chars(s: &str, allowed: impl Fn(u8) -> bool) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() || !b[i + 1].is_ascii_hexdigit() || !b[i + 2].is_ascii_hexdigit() {
                return false;
            }
            i += 3;
        } else if allowed(b[i]) {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

fn is_pchar(c: u8) -> bool {
    is_unreserved(c) || is_sub_delim(c) || c == b':' || c == b'@'
}

/// RFC 3986 `URI`: an absolute URI with a scheme, optional authority, path,
/// query and fragment.
fn is_uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    let sb = scheme.as_bytes();
    if sb.is_empty()
        || !sb[0].is_ascii_alphabetic()
        || !sb.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    {
        return false;
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (hier, query) = rest.split_once('?').unwrap_or((rest, ""));
    let tail_ok = |part: &str| uri_chars(part, |c| is_pchar(c) || c == b'/' || c == b'?');
    if !tail_ok(fragment) || !tail_ok(query) {
        return false;
    }
    let path = match hier.strip_prefix("//") {
        Some(after) => {
            let end = after.find('/').unwrap_or(after.len());
            if !is_authority(&after[..end]) {
                return false;
            }
            &after[end..]
        }
        None => hier,
    };
    uri_chars(path, |c| is_pchar(c) || c == b'/')
}

/// RFC 3986 `authority`: `[userinfo "@"] host [":" port]`.
fn is_authority(s: &str) -> bool {
    let (userinfo, hostport) = match s.rfind('@') {
        Some(i) => (&s[..i], &s[i + 1..]),
        None => ("", s),
    };
    if !uri_chars(userinfo, |c| is_unreserved(c) || is_sub_delim(c) || c == b':') {
        return false;
    }
    let (host_ok, port) = if let Some(inner) = hostport.strip_prefix('[') {
        let Some(close) = inner.find(']') else {
            return false;
        };
        let port = &inner[close + 1..];
        if !port.is_empty() && !port.starts_with(':') {
            return false;
        }
        (is_ipv6(&inner[..close]), port.strip_prefix(':').unwrap_or(""))
    } else {
        let (host, port) = hostport.rsplit_once(':').unwrap_or((hostport, ""));
        (uri_chars(host, |c| is_unreserved(c) || is_sub_delim(c)), port)
    };
    host_ok && port.bytes().all(|c| c.is_ascii_digit())
}

/// RFC 6901 JSON Pointer: empty, or `/`-prefixed tokens where `~` is only
/// ever `~0` or `~1`.
fn is_json_pointer(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if !s.starts_with('/') {
        return false;
    }
    let b = s.as_bytes();
    b.iter().enumerate().all(|(i, c)| *c != b'~' || matches!(b.get(i + 1), Some(b'0' | b'1')))
}

#[cfg(test)]
mod tests {
    use super::check;

    fn valid(format: &str, s: &str) -> bool {
        check(format, s).unwrap_or(true)
    }

    #[test]
    fn dates_and_times() {
        assert!(valid("date", "2024-02-29"));
        assert!(!valid("date", "2023-02-29"));
        assert!(!valid("date", "2026-13-01"));
        assert!(!valid("date", "2026-1-01"));
        assert!(valid("time", "08:30:06.283185Z"));
        assert!(valid("time", "23:59:60Z"));
        assert!(valid("time", "15:59:60-08:00"));
        assert!(!valid("time", "22:59:60Z"));
        assert!(!valid("time", "08:30:06"));
        assert!(!valid("time", "08:30:06+24:00"));
        assert!(valid("date-time", "1963-06-19t08:30:06.28123+01:00"));
        assert!(!valid("date-time", "1963-06-19 08:30:06Z"));
    }

    #[test]
    fn network_formats() {
        assert!(valid("ipv4", "127.0.0.1"));
        assert!(!valid("ipv4", "256.0.0.1"));
        assert!(!valid("ipv4", "1.2.3"));
        assert!(!valid("ipv4", "087.10.0.1"));
        for good in ["::", "::1", "1:2:3:4:5:6:7:8", "1::8", "::ffff:1.2.3.4", "fe80::1:2"] {
            assert!(valid("ipv6", good), "{good}");
        }
        for bad in ["1:2:3:4:5:6:7:8:9", "1::2::3", ":1::", "12345::", "1.2.3.4::", "::1%eth0", ""] {
            assert!(!valid("ipv6", bad), "{bad}");
        }
        assert!(valid("email", "joe.bloggs@example.com"));
        assert!(valid("email", "\"joe bloggs\"@example.com"));
        assert!(valid("email", "joe.bloggs@[127.0.0.1]"));
        assert!(valid("email", "joe.bloggs@[IPv6:::1]"));
        for bad in ["joe..bloggs@example.com", ".joe@example.com", "joe.@example.com", "joe@-example.com", "joe"] {
            assert!(!valid("email", bad), "{bad}");
        }
    }

    #[test]
    fn non_ascii_input_never_panics() {
        // Multi-byte characters at every position of every checker: slicing at a
        // non-boundary used to panic ("12:34:5é"). All formats except
        // json-pointer (RFC 6901 allows any Unicode) are ASCII-only.
        let formats = ["date", "time", "date-time", "email", "ipv4", "ipv6", "uuid", "uri"];
        let seeds = [
            "2024-02-29",
            "12:34:56Z",
            "12:34:56+01:00",
            "2024-02-29T12:34:56Z",
            "joe@example.com",
            "127.0.0.1",
            "::ffff:1.2.3.4",
            "2EB8AA08-AA98-11EA-B4AA-73B441D16380",
            "http://user@example.com:80/a?b#c",
        ];
        for format in formats {
            for seed in seeds {
                for (i, _) in seed.char_indices() {
                    for glyph in ["é", "日", "🌍"] {
                        let mut s = seed.to_string();
                        s.replace_range(i..i + seed[i..].chars().next().map_or(0, char::len_utf8), glyph);
                        assert_eq!(check(format, &s), Some(false), "{format} {s:?}");
                        let mut s = seed.to_string();
                        s.insert_str(i, glyph);
                        assert_eq!(check(format, &s), Some(false), "{format} {s:?}");
                    }
                }
            }
        }
        for (format, s) in [
            ("time", "12:34:5é"),
            ("time", "12:34:56é"),
            ("time", "12:34:56+01:0é"),
            ("time", "é2:34:56Z"),
            ("date", "2024-02-2é"),
            ("date", "2é24-02-29"),
            ("date-time", "2024-02-29T12:34:5é"),
            ("date-time", "2024-02-2éT12:34:56Z"),
            ("email", "é@example.com"),
            ("email", "joe@exämple.com"),
            ("email", "\"é\"@example.com"),
            ("ipv4", "1.2.3.é"),
            ("ipv6", "::é"),
            ("ipv6", "é::"),
            ("uuid", "2EB8AA08-AA98-11EA-B4AA-73B441D1638é"),
            ("uri", "http://exämple.com"),
            ("uri", "http://a/é"),
            ("uri", "é:x"),
        ] {
            assert_eq!(check(format, s), Some(false), "{format} {s:?}");
        }
        // RFC 6901 pointers may hold any Unicode text.
        assert_eq!(check("json-pointer", "/é/日"), Some(true));
        assert_eq!(check("json-pointer", "é"), Some(false));
        // Unknown formats still pass.
        assert_eq!(check("hostname-ish", "é"), None);
    }

    #[test]
    fn identifiers() {
        assert!(valid("uuid", "2EB8AA08-AA98-11EA-B4AA-73B441D16380"));
        assert!(!valid("uuid", "2eb8aa08aa9811eab4aa73b441d16380"));
        assert!(valid("uri", "http://-.~_!$&'()*+,;=:%40:80%2f::::::@example.com"));
        assert!(valid("uri", "http://[2001:db8::7]/c=GB?objectClass?one"));
        assert!(valid("uri", "urn:oasis:names:specification:docbook:dtd:xml:4.1.2"));
        assert!(valid("uri", "mailto:John.Doe@example.com"));
        for bad in ["//foo.bar/?baz=qux#quux", "abc", "http:// x.com", ":// x", "bar,baz:foo", "http://a/%zz"] {
            assert!(!valid("uri", bad), "{bad}");
        }
        assert!(!valid("uri", "http://2001:0db8:85a3:0000:0000:8a2e:0370:7334"));
        assert!(valid("json-pointer", ""));
        assert!(valid("json-pointer", "/foo/0/~0~1"));
        assert!(!valid("json-pointer", "/foo/~2"));
        assert!(!valid("json-pointer", "foo"));
        assert_eq!(check("color", "red"), None);
    }
}

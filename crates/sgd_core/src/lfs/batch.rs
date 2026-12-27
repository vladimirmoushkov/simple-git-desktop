//! The question for the addresses of large files, and its answer: the batch API of Git LFS as its published description
//! has it (`docs/api/batch.md` of git-lfs). Nothing here uses the network.
//!
//! The answer is a stranger's text. Every object that was asked for gets exactly one [`Answer`], also when the server says
//! nothing about it; what nobody asked for is ignored. No error made here has an address or a header in it.

use super::pointer::Pointer;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

/// Asked for at once, as git-lfs does.
pub(crate) const MOST_OBJECTS: usize = 100;
/// No answer for so many objects is longer.
pub(crate) const LONGEST_ANSWER: u64 = 4 * 1024 * 1024;
pub(crate) const MEDIA_TYPE: &str = "application/vnd.git-lfs+json";
/// No answer for so many objects has more commas and opening brackets. Each may begin a value, and a tiny one takes a hundred times
/// its length once it is read. (Those inside a text are counted too, which only makes this stricter.)
const MOST_VALUES: usize = 100_000;
const MOST_HEADERS: usize = 32;
const LONGEST_SECRET: usize = 16 * 1024;
const LONGEST_MESSAGE: usize = 1024;

/// Headers that belong to the connection, or to what we ask for: a server's are not passed on.
const OURS: [&str; 14] = [
    "accept-encoding",
    "connection",
    "content-length",
    "expect",
    "host",
    "if-range",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "range",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// What is to be done with the objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Down,
    Up,
}

/// Where one object is fetched or sent, and until when.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Action {
    pub href: String,
    pub headers: Vec<(String, String)>,
    /// None: the server names no end.
    pub until: Option<SystemTime>,
    /// The server says that no other sign-in is needed.
    pub authenticated: bool,
}

// (the address and the headers are as good as a password)
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Action")
            .field("headers", &self.headers.len())
            .field("until", &self.until)
            .finish_non_exhaustive()
    }
}

/// What the server says about one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    /// `verify`: for an upload, whom to tell that the object is there.
    Go { action: Action, verify: Option<Action> },
    /// An upload is not needed: the server has it.
    There,
    /// It has not got the object, or does not give it. The words are ours, with the server's behind them.
    Refused { code: i64, message: String },
    /// Something that a program can't go on with: no word about the object, no address, one that is none.
    Unusable(&'static str),
}

/// The body of the question. `reference` is the full name of the branch.
pub(crate) fn question(way: Way, objects: &[Pointer], reference: Option<&str>) -> String {
    let objects: Vec<Value> = objects.iter().map(|object| json!({"oid": object.oid, "size": object.size})).collect();
    let mut body = json!({
        "operation": if way == Way::Up { "upload" } else { "download" },
        "transfers": ["basic"],
        "objects": objects,
        "hash_algo": "sha256",
    });
    if let Some(name) = reference {
        body["ref"] = json!({"name": name});
    }
    body.to_string()
}

/// The answers for `asked`, in their order. Err: the text as a whole is no answer.
pub(crate) fn answers(way: Way, text: &[u8], asked: &[Pointer], now: SystemTime) -> Result<Vec<Answer>, &'static str> {
    const NONE: &str = "it answered with something that is not Git LFS";
    if text.iter().filter(|byte| b",[{".contains(byte)).count() > MOST_VALUES {
        return Err(NONE);
    }
    let body: Value = serde_json::from_slice(text).map_err(|_| NONE)?;
    let objects = body.get("objects").and_then(Value::as_array).ok_or(NONE)?;
    if body.get("transfer").and_then(Value::as_str).is_some_and(|name| !name.is_empty() && name != "basic") {
        return Err("it wants to send large files in a way that Simple Git Desktop does not know");
    }
    if body.get("hash_algo").and_then(Value::as_str).is_some_and(|name| name != "sha256") {
        return Err("it names large files by another checksum than SHA-256");
    }
    // (the first word about an object counts)
    let mut said: HashMap<&str, &Value> = HashMap::new();
    for object in objects {
        if let Some(oid) = object.get("oid").and_then(Value::as_str) {
            said.entry(oid).or_insert(object);
        }
    }
    let answer = |object: &Pointer| match said.get(object.oid.as_str()) {
        Some(object) => answer(way, object, now),
        None => Answer::Unusable("the server did not say anything about it"),
    };
    Ok(asked.iter().map(answer).collect())
}

fn answer(way: Way, object: &Value, now: SystemTime) -> Answer {
    if let Some(error) = object.get("error").filter(|error| !error.is_null()) {
        let message = error.get("message").and_then(Value::as_str).unwrap_or_default();
        return Answer::Refused {
            code: error.get("code").and_then(Value::as_i64).unwrap_or_default(),
            message: cleaned(message),
        };
    }
    let authenticated = object.get("authenticated").and_then(Value::as_bool).unwrap_or(false);
    let named = |name: &str| object.get("actions").and_then(|actions| actions.get(name)).filter(|one| !one.is_null());
    let read = |given: &Value| action(given, authenticated, now);
    let answer = match way {
        Way::Down => match named("download") {
            Some(given) => read(given).map(|action| Answer::Go { action, verify: None }),
            None => Err("the server did not say where it is"),
        },
        Way::Up => match named("upload") {
            Some(given) => read(given).and_then(|action| {
                let verify = named("verify").map(read).transpose()?;
                Ok(Answer::Go { action, verify })
            }),
            None => Ok(Answer::There),
        },
    };
    answer.unwrap_or_else(Answer::Unusable)
}

fn action(action: &Value, authenticated: bool, now: SystemTime) -> Result<Action, &'static str> {
    let href = action.get("href").and_then(Value::as_str).unwrap_or_default();
    let is_http = crate::network_policy::is_http(href);
    if !is_http || href.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err("the address that the server gave for it can't be used");
    }
    let Some(headers) = headers(action.get("header")) else {
        return Err("the server gave headers for it that can't be sent");
    };
    Ok(Action { href: href.to_string(), headers, until: until(action, now), authenticated })
}

fn headers(given: Option<&Value>) -> Option<Vec<(String, String)>> {
    let given = match given {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(given) => given.as_object()?,
    };
    if given.len() > MOST_HEADERS {
        return None;
    }
    let is_name = |name: &str| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    };
    let mut headers = Vec::with_capacity(given.len());
    for (name, value) in given {
        let value = value.as_str()?;
        if !is_name(name) || value.bytes().any(|b| b != b'\t' && !(b' '..=b'~').contains(&b)) {
            return None;
        }
        if !OURS.iter().any(|own| own.eq_ignore_ascii_case(name)) {
            headers.push((name.clone(), value.to_string()));
        }
    }
    Some(headers)
}

/// The headers of a sign-in that a server gave over SSH. None: one can't be sent, belongs to the connection, or is longer than
/// any token.
pub(super) fn headers_of_a_sign_in(given: Option<&Value>) -> Option<Vec<(String, String)>> {
    let wanted = match given {
        None | Some(Value::Null) => 0,
        Some(given) => given.as_object()?.len(),
    };
    // (what belongs to the connection is missing in the second list)
    let headers = headers(given).filter(|headers| headers.len() == wanted)?;
    let fits = |(name, value): &(String, String)| name.len() <= 256 && value.len() <= LONGEST_SECRET;
    headers.iter().all(fits).then_some(headers)
}

/// `expires_in` (seconds from now) counts before `expires_at`. A time that can't be read is none.
pub(super) fn until(action: &Value, now: SystemTime) -> Option<SystemTime> {
    if let Some(seconds) = action.get("expires_in").and_then(Value::as_i64).filter(|seconds| *seconds != 0) {
        let length = Duration::from_secs(seconds.unsigned_abs().min(i32::MAX as u64));
        return if seconds > 0 { now.checked_add(length) } else { now.checked_sub(length) };
    }
    let at = seconds_of(action.get("expires_at")?.as_str()?)?;
    // (a server's "no end": the year 1)
    u64::try_from(at)
        .ok()
        .filter(|at| *at > 0)
        .and_then(|at| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(at)))
}

/// The seconds since 1970 of `2026-12-24T01:02:03Z`, with any fraction and any offset (RFC 3339).
fn seconds_of(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let number = |from: usize, to: usize| -> Option<i64> {
        let part = bytes.get(from..to)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0')))
    };
    let is = |at: usize, wanted: &[u8]| bytes.get(at).is_some_and(|byte| wanted.contains(byte));
    if !(is(4, b"-") && is(7, b"-") && is(10, b"Tt ") && is(13, b":") && is(16, b":")) {
        return None;
    }
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut at = 19;
    if is(at, b".") {
        at += 1;
        at += bytes[at..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    }
    let offset = match bytes.get(at..)? {
        b"Z" | b"z" => 0,
        [sign @ (b'+' | b'-'), rest @ ..] if rest.len() == 5 && rest[2] == b':' => {
            let minutes = number(at + 1, at + 3)? * 60 + number(at + 4, at + 6)?;
            if *sign == b'-' { -minutes } else { minutes }
        }
        _ => return None,
    };
    // days since 1970, counted in years that begin in March
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    let days = days + (153 * month + 2) / 5 + day - 1 - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset * 60)
}

/// The message of a body that is an error (`{"message": …}`), as far as it can be shown.
pub(crate) fn message_of(text: &[u8]) -> String {
    let body: Option<Value> = serde_json::from_slice(text).ok();
    cleaned(body.as_ref().and_then(|body| body.get("message")).and_then(Value::as_str).unwrap_or_default())
}

/// A server's words on one line, without what would change the text around them.
pub(super) fn cleaned(words: &str) -> String {
    crate::network_ssh_program::showable(words).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Not more of a message than a person reads. (Only after the look for a secret in it: half of one is one too.)
pub(crate) fn shortened(mut line: String) -> String {
    if line.len() > LONGEST_MESSAGE {
        let end = (0..=LONGEST_MESSAGE).rev().find(|at| line.is_char_boundary(*at)).unwrap_or(0);
        line.truncate(end);
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(digit: char, size: u64) -> Pointer {
        Pointer { oid: digit.to_string().repeat(64), size, extended: false }
    }

    fn read(text: &Value, asked: &[Pointer]) -> Result<Vec<Answer>, &'static str> {
        answers(Way::Down, text.to_string().as_bytes(), asked, SystemTime::UNIX_EPOCH + Duration::from_secs(1_000))
    }

    #[test]
    fn every_object_that_was_asked_for_gets_one_answer() {
        let asked = [object('a', 1), object('b', 2), object('c', 3), object('d', 4), object('e', 5)];
        let at = |digit: char| json!({"download": {"href": format!("https://h.example/{digit}?token=x"), "header": {"X-A": "1"}}});
        let text = json!({"transfer": "basic", "objects": [
            {"oid": "f".repeat(64), "size": 1, "actions": at('f')},
            {"oid": asked[2].oid, "size": 3, "error": {"code": 404, "message": "not\r\n\u{1b}[31m \u{202e}he\u{2066}re\u{7}"}},
            {"oid": asked[1].oid, "size": 2},
            {"oid": asked[0].oid, "size": 99, "actions": at('a'), "authenticated": true},
            {"oid": asked[0].oid, "size": 1, "actions": at('z')},
            {"oid": asked[4].oid, "size": 5, "actions": {"download": {"href": "file:///etc/passwd"}}},
        ]});
        let found = read(&text, &asked).unwrap();
        assert_eq!(found.len(), 5);
        assert!(
            matches!(&found[0], Answer::Go { action, .. } if action.href.ends_with("/a?token=x") && action.authenticated)
        );
        assert!(matches!(found[1], Answer::Unusable(_)) && matches!(found[3], Answer::Unusable(_)));
        assert_eq!(found[2], Answer::Refused { code: 404, message: "not here".to_string() });
        assert!(matches!(found[4], Answer::Unusable(_)));
        assert!(!format!("{found:?}").contains("token"));
    }

    #[test]
    fn an_upload_is_needed_only_where_the_server_names_an_address() {
        let asked: Vec<Pointer> = "abcdefg".chars().map(|digit| object(digit, 1)).collect();
        let to = |url: &str| json!({"href": url});
        let text = json!({"objects": [
            {"oid": asked[0].oid, "size": 1, "authenticated": true,
             "actions": {"upload": to("https://h.example/up"), "verify": to("https://h.example/ok")}},
            {"oid": asked[1].oid, "size": 1},
            {"oid": asked[2].oid, "size": 1, "actions": null},
            {"oid": asked[3].oid, "size": 1, "error": {"code": 422, "message": "no"}},
            {"oid": asked[4].oid, "size": 1, "actions": {"upload": to("https://h.example/up"), "verify": to("ftp://h.example/")}},
            {"oid": asked[5].oid, "size": 1, "actions": {"upload": "https://h.example/up"}},
        ]});
        let found = answers(Way::Up, text.to_string().as_bytes(), &asked, SystemTime::now()).unwrap();
        assert!(
            matches!(&found[0], Answer::Go { action, verify: Some(verify) } if action.authenticated && verify.href.ends_with("/ok"))
        );
        assert_eq!((&found[1], &found[2]), (&Answer::There, &Answer::There));
        assert!(matches!(found[3], Answer::Refused { code: 422, .. }));
        // (what can't be read, or is not said, is never taken for "it is there")
        assert!(found[4..].iter().all(|answer| matches!(answer, Answer::Unusable(_))), "{found:?}");
        assert!(question(Way::Up, &asked, None).contains("\"operation\":\"upload\""));
    }

    #[test]
    fn what_is_no_answer_is_told_apart() {
        for text in [json!([]), json!({}), json!({"message": "x"}), json!({"objects": {}})] {
            assert!(read(&text, &[]).is_err(), "{text}");
        }
        assert!(answers(Way::Down, b"<html>", &[], SystemTime::now()).is_err());
        let with = |count: usize| format!(r#"{{"objects":[],"x":[{}{{}}]}}"#, "{},".repeat(count));
        let of = |text: &str| answers(Way::Up, text.as_bytes(), &[], SystemTime::now());
        // (a comma and a bracket for each, and five around them)
        assert_eq!(of(&with(MOST_VALUES / 2 - 3)), Ok(Vec::new()));
        let long = with(LONGEST_ANSWER as usize / 3 - 10);
        assert!(long.len() as u64 <= LONGEST_ANSWER && of(&long).is_err());
        assert!(read(&json!({"transfer": "tus", "objects": []}), &[]).is_err());
        assert!(read(&json!({"hash_algo": "sha512", "objects": []}), &[]).is_err());
        assert_eq!(read(&json!({"objects": [], "transfer": ""}), &[]), Ok(Vec::new()));
    }

    #[test]
    fn a_header_of_the_connection_is_not_passed_on_and_a_broken_one_is_not_sent() {
        let of = |header: Value| headers(Some(&header));
        let passed = of(
            json!({"Authorization": "Basic x", "hOST": "other", "Range": "bytes=0-1", "Transfer-Encoding": "chunked"}),
        );
        assert_eq!(passed, Some(vec![("Authorization".to_string(), "Basic x".to_string())]));
        for bad in [json!({"A": "b\r\nHost: x"}), json!({"A B": "c"}), json!({"": "c"}), json!({"A": 1}), json!([1])] {
            assert_eq!(of(bad.clone()), None, "{bad}");
        }
        let many: serde_json::Map<String, Value> = (0..33).map(|n| (format!("X-{n}"), json!("1"))).collect();
        assert_eq!(of(Value::Object(many)), None);
        assert_eq!(headers(None), Some(Vec::new()));
    }

    #[test]
    fn a_time_is_read_with_its_offset() {
        for (text, seconds) in [
            ("1970-01-01T00:00:00Z", Some(0)),
            ("2000-02-29T12:00:00Z", Some(951_825_600)),
            ("2026-12-24T01:02:03Z", Some(1_798_074_123)),
            ("2026-12-24T01:02:03.123456Z", Some(1_798_074_123)),
            ("2026-12-24T03:02:03+02:00", Some(1_798_074_123)),
            ("2026-12-23T19:32:03-05:30", Some(1_798_074_123)),
            ("0001-01-01T00:00:00Z", Some(-62_135_596_800)),
            ("2026-13-24T01:02:03Z", None),
            ("2026-12-24T01:02:03", None),
            ("tomorrow", None),
        ] {
            assert_eq!(seconds_of(text), seconds, "{text}");
        }
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let at =
            |action: Value| until(&action, now).map(|at| at.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs());
        assert_eq!(at(json!({"expires_in": 60, "expires_at": "2026-12-24T01:02:03Z"})), Some(1_060));
        assert_eq!(at(json!({"expires_in": -10})), Some(990));
        assert_eq!(at(json!({"expires_at": "0001-01-01T00:00:00Z"})), None);
        assert_eq!(at(json!({})), None);
    }
}

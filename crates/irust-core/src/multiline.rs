//! IRCv3 `draft/multiline`: building the batch we send, and putting a
//! received one back together.

use std::collections::HashMap;

use irust_proto::RawMessage;

/// Most bytes of text in one wire line, so the whole line stays within IRC's limit.
const PIECE_LIMIT: usize = 400;
/// Bounds on what an incoming batch may make us hold.
const MAX_OPEN: usize = 8;
const MAX_LINES: usize = 200;

/// What the server said it accepts (`draft/multiline=max-bytes=..,max-lines=..`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_lines: usize,
}

impl Limits {
    pub fn parse(value: &str) -> Option<Limits> {
        let mut max_bytes = None;
        let mut max_lines = usize::MAX;
        for item in value.split(',') {
            match item.split_once('=') {
                Some(("max-bytes", v)) => max_bytes = v.parse().ok(),
                Some(("max-lines", v)) => max_lines = v.parse().ok()?,
                _ => {}
            }
        }
        // `max-bytes` is required by the specification
        max_bytes.filter(|&b| b > 0 && max_lines > 0).map(|max_bytes| Limits { max_bytes, max_lines })
    }
}

/// Cuts a line into pieces that join back exactly, preferably after a space.
fn pieces(line: &str, limit: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line;
    while rest.len() > limit {
        let mut end = limit;
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(space) = rest[..end].rfind(' ') {
            end = space + 1;
        }
        if end == 0 {
            // a limit smaller than one character: take the character anyway
            end = rest.chars().next().map_or(rest.len(), char::len_utf8);
        }
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out.push(rest);
    out
}

/// The wire lines that send `text` (lines separated by `\n`) to `target` as
/// multiline batches. `None` if a plain `PRIVMSG` is all it takes, or if the
/// text cannot go in a batch (CTCP). `next_ref` numbers the batches.
pub fn wire_lines(target: &str, text: &str, limits: Limits, next_ref: &mut u32) -> Option<Vec<String>> {
    let text = text.trim_end_matches('\n');
    if !text.contains('\n') && text.len() <= PIECE_LIMIT {
        return None;
    }
    if text.split('\n').any(|l| l.starts_with('\u{1}')) {
        return None;
    }
    let limit = PIECE_LIMIT.min(limits.max_bytes);

    // (concat, piece), grouped so that each group fits the server's limits
    let mut batches: Vec<Vec<(bool, &str)>> = vec![Vec::new()];
    let mut bytes = 0;
    for line in text.split('\n') {
        for (i, piece) in pieces(line, limit).into_iter().enumerate() {
            let batch = batches.last_mut().expect("never empty");
            let mut concat = i > 0;
            let newline = usize::from(!batch.is_empty() && !concat);
            if !batch.is_empty() && (batch.len() >= limits.max_lines || bytes + newline + piece.len() > limits.max_bytes) {
                batches.push(Vec::new());
                bytes = 0;
                concat = false;
            }
            let batch = batches.last_mut().expect("never empty");
            bytes += usize::from(!batch.is_empty() && !concat) + piece.len();
            batch.push((concat, piece));
        }
    }

    let mut out = Vec::new();
    for batch in batches {
        // a batch of blank lines only is refused
        if batch.iter().all(|(_, p)| p.is_empty()) {
            continue;
        }
        if let [(_, only)] = batch[..] {
            out.push(format!("PRIVMSG {target} :{only}"));
            continue;
        }
        *next_ref = next_ref.wrapping_add(1);
        let id = format!("ml{next_ref}");
        out.push(format!("BATCH +{id} draft/multiline {target}"));
        for (concat, piece) in batch {
            let tag = if concat { ";draft/multiline-concat" } else { "" };
            out.push(format!("@batch={id}{tag} PRIVMSG {target} :{piece}"));
        }
        out.push(format!("BATCH -{id}"));
    }
    Some(out)
}

#[derive(Debug)]
struct Open {
    opener: RawMessage,
    /// One message per logical line, pieces already joined.
    lines: Vec<RawMessage>,
}

/// Holds the lines of an incoming multiline batch until it closes, then hands
/// back one message per line, so everything after it (ignores, highlight,
/// logs, plugins) sees whole lines carrying the batch's time and account.
#[derive(Debug, Default)]
pub struct Assembler {
    open: HashMap<String, Open>,
}

impl Assembler {
    /// The messages to process now: `msg` itself, nothing yet, or a whole batch.
    pub fn feed(&mut self, msg: RawMessage) -> Vec<RawMessage> {
        if msg.command == "BATCH" {
            let Some(reference) = msg.params.first().cloned() else {
                return vec![msg];
            };
            if let Some(id) = reference.strip_prefix('+') {
                if msg.params.get(1).is_some_and(|t| t == "draft/multiline" || t == "multiline") && self.open.len() < MAX_OPEN {
                    self.open.insert(id.to_string(), Open { opener: msg, lines: Vec::new() });
                    return Vec::new();
                }
            } else if let Some(open) = reference.strip_prefix('-').and_then(|id| self.open.remove(id)) {
                return open.lines;
            }
            return vec![msg];
        }
        let Some(open) = msg.tags.get("batch").and_then(Option::as_ref).and_then(|id| self.open.get_mut(id)) else {
            return vec![msg];
        };
        if !matches!(msg.command.as_str(), "PRIVMSG" | "NOTICE") || msg.params.len() < 2 {
            return vec![msg];
        }
        if msg.tags.contains_key("draft/multiline-concat") {
            if let Some(last) = open.lines.last_mut() {
                last.params[1].push_str(&msg.params[1]);
                return Vec::new();
            }
        }
        let mut line = msg;
        let mut tags = open.opener.tags.clone();
        // the batch has one msgid: it belongs to the first line
        if !open.lines.is_empty() {
            tags.remove("msgid");
        }
        line.tags = tags;
        if line.prefix.is_none() {
            line.prefix = open.opener.prefix.clone();
        }
        open.lines.push(line);
        if open.lines.len() >= MAX_LINES {
            return std::mem::take(&mut open.lines);
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irust_proto::parse;

    const L: Limits = Limits { max_bytes: 2000, max_lines: 10 };

    fn feed_all(a: &mut Assembler, lines: &[&str]) -> Vec<RawMessage> {
        lines.iter().flat_map(|l| a.feed(parse(l).unwrap())).collect()
    }

    #[test]
    fn limits_need_max_bytes() {
        assert_eq!(Limits::parse("max-bytes=2000,max-lines=10"), Some(L));
        assert_eq!(Limits::parse("max-lines=10"), None);
        assert_eq!(Limits::parse("max-bytes=0,max-lines=0"), None);
    }

    #[test]
    fn a_short_single_line_needs_no_batch() {
        assert_eq!(wire_lines("#c", "hello", L, &mut 0), None);
        assert_eq!(wire_lines("#c", "hello\n", L, &mut 0), None);
    }

    #[test]
    fn two_lines_make_one_batch() {
        assert_eq!(
            wire_lines("#c", "one\ntwo", L, &mut 0).unwrap(),
            ["BATCH +ml1 draft/multiline #c", "@batch=ml1 PRIVMSG #c :one", "@batch=ml1 PRIVMSG #c :two", "BATCH -ml1"]
        );
    }

    #[test]
    fn a_long_line_is_cut_with_concat_and_joins_back_exactly() {
        let long = "word ".repeat(150);
        let lines = wire_lines("#c", &long, L, &mut 0).unwrap();
        assert!(lines[2].starts_with("@batch=ml1;draft/multiline-concat "));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let got = feed_all(&mut Assembler::default(), &refs);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].params[1], long);
    }

    #[test]
    fn the_server_limits_split_the_text_into_batches() {
        let small = Limits { max_bytes: 2000, max_lines: 2 };
        let lines = wire_lines("#c", "a\nb\nc", small, &mut 0).unwrap();
        assert_eq!(lines.last().unwrap(), "PRIVMSG #c :c");
        assert_eq!(lines.len(), 5);
        let tiny = Limits { max_bytes: 3, max_lines: 10 };
        assert_eq!(wire_lines("#c", "ab\ncd", tiny, &mut 0).unwrap(), ["PRIVMSG #c :ab", "PRIVMSG #c :cd"]);
    }

    #[test]
    fn ctcp_never_goes_in_a_batch() {
        assert_eq!(wire_lines("#c", "a\n\u{1}PING\u{1}", L, &mut 0), None);
    }

    #[test]
    fn received_lines_carry_the_batch_tags_and_one_msgid() {
        let got = feed_all(
            &mut Assembler::default(),
            &[
                "@msgid=x;time=2026-12-29T10:00:00.000Z;account=bob :bob!b@h BATCH +r draft/multiline #c",
                "@batch=r :bob!b@h PRIVMSG #c :first",
                "@batch=r :bob!b@h PRIVMSG #c :sec",
                "@batch=r;draft/multiline-concat :bob!b@h PRIVMSG #c :ond",
                ":bob!b@h BATCH -r",
            ],
        );
        assert_eq!(got.iter().map(|m| m.params[1].as_str()).collect::<Vec<_>>(), ["first", "second"]);
        assert!(got[0].tags.contains_key("msgid") && !got[1].tags.contains_key("msgid"));
        assert!(got.iter().all(|m| m.tags.contains_key("time") && m.tags.contains_key("account")));
    }

    #[test]
    fn other_batches_and_other_messages_pass_through() {
        let mut a = Assembler::default();
        assert_eq!(feed_all(&mut a, &["BATCH +n netsplit x y", "@batch=n :a!b@c QUIT :x y", "BATCH -n"]).len(), 3);
        assert_eq!(feed_all(&mut a, &[":a!b@c PRIVMSG #c :plain"]).len(), 1);
    }
}

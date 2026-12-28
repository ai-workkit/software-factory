//! GitHub 화면에 나오지 않지만 주석, 보이지 않는 문자, 링크 정의가 아닌 것 찾기(SPEC §5). Go `internal/pipeline/unseen.go`와 같다.
//!
//! 링크 제목, 빈칸이 든 링크·그림의 주소, 빈칸이 든 그림의 대체 글, HTML 태그의 속성, `<? ?>` 같은 주석 밖의 HTML,
//! 코드 블록 머리의 언어 이름 뒤 글, 부르지 않는 각주와 이름이 같은 둘째 각주, 표의 머리글보다 많은 칸이다.
//! 코드 블록의 언어 이름, HTML 태그 이름, 각주 이름은 유니코드 빈칸에서 끝난 것으로 본다.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use caseless::Caseless;
use regex::Regex;

use super::blocks::{columns, LineKind, TextLine};
use super::hidden::{fold_label, Definition, BLOCK_PREFIX};
use super::{blank, re};

/// Markdown의 문단과 HTML 블록을 읽어 찾은 것이다.
#[derive(Default)]
pub(super) struct Markup {
    /// 화면에 나오지 않아 지울 구간
    pub hidden: Vec<Range<usize>>,
    /// 문장 안의 태그와 `<? ?>`. 안에 적은 `<!--`가 화면에서 주석을 열 수 있다
    pub html: Vec<Range<usize>>,
    /// 화면에 나오는 각주 부르기의 이름과 자리
    pub calls: Vec<(String, usize)>,
}

/// 태그에 남기는 속성이다. 값에 빈칸이 있으면 이것도 지운다.
const SHOWN_ATTRIBUTES: [&str; 10] = [
    "align", "colspan", "height", "href", "open", "rowspan", "src", "start", "valign", "width",
];

/// 이보다 긴 백틱 묶음은 GitHub이 코드로 읽지 않는다.
const MAX_BACKTICKS: usize = 80;

/// GitHub은 괄호를 이보다 깊게 겹친 주소를 링크로 읽지 않는다.
const MAX_PARENS: usize = 32;

static OPEN_TAG: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"^<[A-Za-z][A-Za-z0-9-]*(?:[ \t\n]+[A-Za-z_:][A-Za-z0-9_.:-]*(?:[ \t\n]*=[ \t\n]*(?:[^ \t\n"'=<>`]+|'[^']*'|"[^"]*"))?)*[ \t\n]*/?>"#,
    )
});
static CLOSE_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"^</[A-Za-z][A-Za-z0-9-]*[ \t\n]*>"));
static AUTOLINK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^<(?:[A-Za-z][A-Za-z0-9+.-]{1,31}:[^ \t\n<>]*|[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9.-]+)>",
    )
});
/// 화면에서도 `<!` 선언인 것이 확실한 꼴
static UPPER_DECLARATION: LazyLock<Regex> = LazyLock::new(|| re(r"^<![A-Z]+[ \t\n]"));
/// 각주 부르기를 여는 `^`의 꼴이다. 역슬래시나 문자 참조로 적어도 GitHub은 각주로 읽는다
static NOTE_CARET: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:\\?\^|&(?:#0*94|#[xX]0*5[eE]|Hat);)"));
static DECLARATION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?s)^<(?:\?.*?\?>|!\[CDATA\[.*?\]\]>|![A-Za-z][^>]*>)"));
static LINK_LABEL: LazyLock<Regex> = LazyLock::new(|| re(r"^\[(?:\\(?s:.)|[^\[\]\\])*\]"));
static NOTE_START: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*(\[\^([^\] \t]+)\]:)")
});
static NEXT_NOTE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*\[\^([^\] \t]+)\]:")
});
static CONTINUATION: LazyLock<Regex> = LazyLock::new(|| re(r"^[ \t]*(?:>[ \t]*)*"));
/// 여는 울타리. 뒤의 첫 낱말이 언어 이름이다
static FENCE_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"(?:`{3,}|~{3,})[ \t]*"));
/// 목록의 체크박스. 같은 이름의 링크 정의가 있어도 링크를 부르지 않는다
pub(super) static CHECKBOX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^(?:[ \t]*>)*[ \t]*(?:(?:[-*+]|[0-9]{1,9}[.)])[ \t]+)+(\[[ \txX]\])(?:[ \t]|$)")
});

/// 빈칸이 있는지다. 전각 빈칸 같은 유니코드 빈칸도 센다. 빈칸 없이 이은 글은 경로나 이름과 가를 수 없어 남긴다.
pub(super) fn spaced(s: &str) -> bool {
    s.contains(char::is_whitespace)
}

/// 화면에서 함께 읽히는 글이다. 줄마다 인용 표시와 들여쓰기를 뗐다. `at`은 바이트마다의 원래 자리다.
#[derive(Default)]
struct Segment {
    text: String,
    at: Vec<usize>,
    /// 각주 안이다
    note: bool,
}

impl Segment {
    fn add(&mut self, text: &str, skip: &[Range<usize>], range: Range<usize>) {
        let mut from = range.start;
        // `skip`은 겹치지 않고 앞에서부터다
        let first = skip.partition_point(|p| p.end <= range.start);
        for p in skip[first..].iter().take_while(|p| p.start < range.end) {
            if from < p.start {
                self.push(text, from..p.start);
            }
            from = from.max(p.end);
        }
        if from < range.end {
            self.push(text, from..range.end);
        }
    }

    fn push(&mut self, text: &str, range: Range<usize>) {
        self.text.push_str(&text[range.clone()]);
        self.at.extend(range);
    }

    /// `[i, j)`에 해당하는 원래 글의 구간이다.
    fn source(&self, i: usize, j: usize) -> Range<usize> {
        self.at[i]..self.at[j - 1] + 1
    }
}

/// 문단과 HTML 블록을 하나씩 모은다. 표의 줄은 칸마다 나눈다. `raw`면 HTML 블록만, 아니면 그 밖의 글만 모은다.
/// `skip`은 읽지 않는 구간이다. 둘째 값은 표의 머리글보다 많아 화면에 나오지 않는 칸이다.
fn segments(
    text: &str,
    lines: &[TextLine],
    raw: bool,
    skip: &[Range<usize>],
) -> (Vec<Segment>, Vec<Range<usize>>) {
    let row = |i: usize| lines.get(i).is_some_and(|l| l.table);
    let mut out = Vec::new();
    let mut extra = Vec::new();
    // 읽고 있는 표의 머리글 칸 수
    let mut shown = 0;
    let mut n = 0;
    while n < lines.len() {
        let first = &lines[n];
        if first.raw != raw || !raw && first.kind != LineKind::Prose {
            n += 1;
            continue;
        }
        let mut s = Segment {
            note: first.note,
            ..Segment::default()
        };
        let prefix = BLOCK_PREFIX.find(&text[first.span.clone()]);
        s.add(
            text,
            skip,
            first.span.start + prefix.map_or(0, |m| m.end())..first.span.end,
        );
        if !raw && (row(n) || row(n + 1)) {
            if !row(n) {
                shown = columns(&s.text);
            }
            cells(&s, shown, &mut out, &mut extra);
            n += 1;
            continue;
        }
        n += 1;
        while n < lines.len() && lines[n].join && lines[n].raw == raw && !row(n) && !row(n + 1) {
            let span = lines[n].span.clone();
            // 앞줄의 줄바꿈
            s.add(text, skip, span.start - 1..span.start);
            let prefix = CONTINUATION.find(&text[span.clone()]);
            s.add(
                text,
                skip,
                span.start + prefix.map_or(0, |m| m.end())..span.end,
            );
            n += 1;
        }
        out.push(s);
    }
    (out, extra)
}

/// 표의 한 줄을 `\|`가 아닌 `|`에서 나눈다. 코드 안의 `|`도 칸을 나눈다.
/// `shown`칸까지가 화면에 나온다. 그 뒤에 글이 있으면 `extra`에 더한다.
fn cells(row: &Segment, shown: usize, out: &mut Vec<Segment>, extra: &mut Vec<Range<usize>>) {
    let bytes = row.text.as_bytes();
    // 줄을 여는 `|`는 칸을 나누지 않는다
    let lead = bytes.iter().position(|c| !matches!(c, b' ' | b'\t'));
    let start = lead.filter(|i| bytes[*i] == b'|').map_or(0, |i| i + 1);
    let mut from = start;
    let mut count = 0;
    for i in start..=bytes.len() {
        if i < bytes.len() && (bytes[i] != b'|' || i > 0 && bytes[i - 1] == b'\\') {
            continue;
        }
        out.push(Segment {
            text: row.text[from..i].to_string(),
            at: row.at[from..i].to_vec(),
            note: row.note,
        });
        from = i + 1;
        count += 1;
        if count == shown && i < bytes.len() {
            let end = row.text.trim_end_matches([' ', '\t']).len();
            if !row.text[from..].trim_matches([' ', '\t', '|']).is_empty() {
                extra.push(row.source(from, end));
            }
            break;
        }
    }
}

/// 각주를 여는 줄에서 연 각주 이름의 자리다. 한 줄에 겹쳐 열 수 있다.
fn note_head(line: &str) -> Vec<Range<usize>> {
    let head = NOTE_START.captures(line);
    let Some((mark, label)) = head.and_then(|h| h.get(1).zip(h.get(2))) else {
        return Vec::new();
    };
    let mut labels = vec![label.range()];
    let mut at = mark.end();
    while let Some((whole, inner)) = NEXT_NOTE
        .captures(&line[at..])
        .and_then(|n| n.get(0).zip(n.get(1)))
    {
        labels.push(at + inner.start()..at + inner.end());
        at += whole.end();
    }
    labels
}

/// 블록을 읽는 코드가 이 줄에서 연 각주의 이름 자리다. 각주를 열지 않은 줄의 같은 글은 이름이 아니다.
/// 이름 모으기, 부른 이름 판정, 둘째 정의 판정이 모두 이것을 쓴다.
fn opened_notes(line: &str, l: &TextLine) -> Vec<Range<usize>> {
    let mut labels = note_head(line);
    labels.truncate(l.noted);
    labels
}

/// 유니코드의 대소문자 접기에는 있지만 GitHub은 접지 않는 새 글자인지다.
fn unfolded(c: char) -> bool {
    matches!(c,
        '\u{1c89}' | '\u{1c90}'..='\u{1cbf}' | '\u{2c2f}' | '\u{a7b8}'..='\u{a7f5}'
        | '\u{10570}'..='\u{10595}' | '\u{10d50}'..='\u{10d65}' | '\u{16e40}'..='\u{16e5f}'
        | '\u{16ea0}'..='\u{16eb8}')
}

/// 각주와 링크의 이름을 비교하는 꼴이다. GitHub처럼 유니코드 전체 대소문자 접기를 한다(`ß`와 `SS`는 같은 이름이다).
/// 각주의 부름, 정의, 둘째 정의와 링크의 부름, 정의를 모두 이것으로 비교한다.
pub(super) fn fold_case(label: &str) -> String {
    let mut name = String::new();
    for c in label.chars() {
        if unfolded(c) {
            name.push(c);
        } else {
            name.extend(std::iter::once(c).default_case_fold());
        }
    }
    name
}

/// 글에 있는 각주의 이름이다.
fn note_names(text: &str, lines: &[TextLine]) -> HashSet<String> {
    let mut names = HashSet::new();
    for l in lines {
        let line = &text[l.span.clone()];
        names.extend(
            opened_notes(line, l)
                .into_iter()
                .map(|r| fold_case(&line[r])),
        );
    }
    names
}

/// GitHub이 링크 정의의 이름으로 읽는 가장 긴 길이다.
const MAX_LABEL: usize = 1000;

/// GitHub이 링크 정의로 읽는 것이 확실해 인라인 표기를 읽을 때 빼는 구간이다.
/// 정의는 문단의 첫머리나 다른 정의 바로 뒤에서만 읽힌다. 문단 가운데와 표의 같은 글은 화면에 나오므로 뺄 수 없다.
fn read_as_definitions(text: &str, lines: &[TextLine], defs: &[Definition]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut n = 0;
    let mut end = None;
    for d in defs {
        while n + 1 < lines.len() && lines[n + 1].span.start <= d.span.start {
            n += 1;
        }
        let l = &lines[n];
        let header = lines.get(n + 1).is_some_and(|l| l.table);
        let joined = l.join && end != l.span.start.checked_sub(1);
        if l.kind != LineKind::Prose || l.raw || l.table || header || joined {
            continue;
        }
        if d.label.len() > MAX_LABEL || !destination(&text[d.destination.clone()]) {
            continue;
        }
        // 여러 줄인 정의는 한 문단 안에 있어야 한다. 제목이나 목록이 끊으면 정의가 아니다
        let mut rest = lines[n + 1..]
            .iter()
            .take_while(|l| l.span.start < d.span.end);
        // 같은 문단의 뒤쪽 줄이 표의 머리가 되면 GitHub은 앞줄의 정의를 읽지 않는다
        let after = lines[n + 1..].iter().find(|l| !l.join || l.table);
        if rest.any(|l| !l.join || l.table) || after.is_some_and(|l| l.table) {
            continue;
        }
        out.push(d.span.clone());
        end = Some(d.span.end);
    }
    out
}

/// 정의의 주소를 GitHub도 주소로 읽는지다. 짝 없는 `)`나 너무 깊은 괄호가 있으면 아니다.
fn destination(address: &str) -> bool {
    if address.starts_with('<') {
        return true;
    }
    let s = address.as_bytes();
    let mut depth = 0;
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            _ if escapes(s, i) => i += 1,
            b'(' => depth += 1,
            b')' if depth == 0 => return false,
            b')' => depth -= 1,
            _ => {}
        }
        if depth > MAX_PARENS {
            return false;
        }
        i += 1;
    }
    true
}

/// 인라인 표기를 읽는 한 가지 방식이다. GitHub이 어떻게 읽는지 확실하지 않은 것은 방식마다 다르게 읽는다.
struct Reading<'a> {
    /// 링크 정의가 있는 것으로 보는 이름
    defined: &'a HashSet<String>,
    ticks: TickRule,
}

#[derive(Clone, Copy, PartialEq)]
enum TickRule {
    /// 짝 없는 백틱 뒤의 백틱은 모두 글자다
    Plain,
    /// GitHub의 짝 찾기를 그대로 따른다
    Code,
    /// `Code`에 더해 맨 주소가 안의 백틱을 삼킨다
    Swallow,
}

/// 문단을 읽는 방식 전부다. 어느 한 방식에서든 화면에 없는 글은 지우고, 모든 방식에서 부른 각주만 부른 것으로 본다.
/// 정의로 보이는 글을 GitHub이 정의로 읽지 않을 수 있어, 정의가 하나도 없다고(`none`) 보고도 읽는다.
fn readings<'a>(defined: &'a HashSet<String>, none: &'a HashSet<String>) -> Vec<Reading<'a>> {
    let mut out = Vec::new();
    for names in [defined, none] {
        for ticks in [TickRule::Plain, TickRule::Code, TickRule::Swallow] {
            out.push(Reading {
                defined: names,
                ticks,
            });
        }
        if defined.is_empty() {
            break;
        }
    }
    out
}

/// 글의 태그, 링크, 각주 부르기를 읽는다. `defined`는 링크 정의가 있는 이름이다. `text`는 줄바꿈을 LF로 맞춘 글이다.
pub(super) fn scan_markup(
    text: &str,
    lines: &[TextLine],
    defs: &[Definition],
    defined: &HashSet<String>,
) -> Markup {
    let mut m = Markup::default();
    // 링크 정의로 읽힌 구간은 빼고 읽는다
    let skip = read_as_definitions(text, lines, defs);
    let (prose, extra) = segments(text, lines, false, &skip);
    m.hidden = extra;
    let notes = note_names(text, lines);
    let none = HashSet::new();
    let ways = readings(defined, &none);
    for s in prose {
        let mut calls: Option<Vec<(String, usize)>> = None;
        for way in &ways {
            let found = m.inline(&s, way, &notes);
            match &mut calls {
                None => calls = Some(found),
                // 둘 다 앞에서부터다
                Some(both) => both.retain(|c| {
                    found
                        .binary_search_by_key(&c.1, |f| f.1)
                        .is_ok_and(|i| found[i] == *c)
                }),
            }
        }
        m.calls.extend(calls.unwrap_or_default());
    }
    for s in segments(text, lines, true, &[]).0 {
        m.block(&s);
    }
    // 여는 울타리의 언어 이름 뒤 글은 화면에 나오지 않는다
    for l in lines {
        if l.kind != LineKind::Opens || l.raw {
            continue;
        }
        let Some(head) = FENCE_HEAD.find(&text[l.span.clone()]) else {
            continue;
        };
        let from = l.span.start + head.end();
        if let Some(name) = text[from..l.span.end].find(char::is_whitespace) {
            if !blank(&text[from + name..l.span.end]) {
                m.hidden.push(from + name..l.span.end);
            }
        }
    }
    m
}

struct Bracket {
    /// `[`의 자리
    at: usize,
    image: bool,
    /// 안에서 글자가 아닌 것(줄바꿈, 코드, 태그, 링크)이 처음 나온 자리
    cut: Option<usize>,
}

/// GitHub이 백틱의 짝을 찾는 방식이다. 끝까지 찾지 못한 적이 있으면 그때 기억한 자리로만 다시 찾는다.
struct CodeTicks {
    /// 길이마다 마지막으로 본 묶음의 자리
    seen: [usize; MAX_BACKTICKS + 1],
    scanned: bool,
}

impl CodeTicks {
    /// `i`에서 연 길이 `n`의 코드의 길이다. 코드가 아니면 `n`이다.
    fn size(&mut self, s: &[u8], i: usize, n: usize) -> usize {
        if n > MAX_BACKTICKS || self.scanned && self.seen[n] <= i + n {
            return n;
        }
        let mut at = i + n;
        while let Some(j) = s[at..].iter().position(|c| *c == b'`') {
            at += j;
            let m = backticks(&s[at..]);
            if m <= MAX_BACKTICKS {
                self.seen[m] = at;
            }
            at += m;
            if m == n {
                return at - i;
            }
        }
        self.scanned = true;
        n
    }
}

/// `i`에 글자가 아닌 것이 있다고 적는다.
fn node(open: &mut [Bracket], i: usize) {
    for b in open.iter_mut().rev().take_while(|b| b.cut.is_none()) {
        b.cut = Some(i);
    }
}

/// 맨 주소의 호스트가 될 수 있는 글자로 시작하는지다. 아니면 GitHub은 주소로 읽지 않는다.
fn domain_start(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_alphanumeric)
}

/// GitHub이 맨 주소로 읽는 시작인지다. `before`는 `://`나 `www.` 앞의 글이다.
fn linked_scheme(before: &str, rest: &str) -> bool {
    rest.starts_with("www.") || ["http", "https", "ftp"].iter().any(|s| before.ends_with(s))
}

/// 문장 안에서 `<!--`로 연 주석의 길이다. 주석이 아니면 `<!--`의 길이다.
/// GitHub은 안의 `-`를 뒤의 글자와 묶어 읽어, `--->`처럼 끝이 어긋나면 닫은 것으로 보지 않는다.
fn inline_comment(s: &[u8]) -> usize {
    if s.starts_with(b"<!-->") {
        return 5;
    }
    if s.starts_with(b"<!--->") {
        return 6;
    }
    let mut i = 4;
    while i + 1 < s.len() {
        if s[i] == b'-' {
            if s[i + 1] != b'-' {
                i += 1;
            } else if s.get(i + 2) == Some(&b'>') {
                return i + 3;
            } else {
                i += 2;
            }
        }
        i += 1;
    }
    4
}

fn backticks(s: &[u8]) -> usize {
    s.iter().take_while(|c| **c == b'`').count()
}

/// 백틱 `n`개로 연 인라인 코드의 길이다. 같은 길이의 백틱이 뒤에 없으면 코드가 아니고 `n`이다.
fn code_size(s: &[u8], n: usize) -> usize {
    let mut at = n;
    while let Some(i) = s[at..].iter().position(|c| *c == b'`') {
        at += i;
        let m = backticks(&s[at..]);
        at += m;
        if m == n {
            return at;
        }
    }
    n
}

/// `(`부터의 링크 주소와 제목이다. `end`는 `)`의 다음이다.
struct InlineLink {
    address: usize,
    address_end: usize,
    end: usize,
}

fn escapes(s: &[u8], i: usize) -> bool {
    s[i] == b'\\' && s.get(i + 1).is_some_and(u8::is_ascii_punctuation)
}

/// `i`부터 역슬래시 없는 `end`를 찾는다. `stop`의 글자가 먼저 나오면 없는 것으로 본다.
fn closing(s: &[u8], mut i: usize, end: u8, stop: &[u8]) -> Option<usize> {
    while i < s.len() {
        if escapes(s, i) {
            i += 1;
        } else if s[i] == end {
            return Some(i);
        } else if stop.contains(&s[i]) {
            return None;
        }
        i += 1;
    }
    None
}

fn read_link(text: &str, at: usize) -> Option<InlineLink> {
    let s = text.as_bytes();
    if s.get(at) != Some(&b'(') {
        return None;
    }
    let skip = |mut i: usize| {
        while matches!(s.get(i), Some(b' ' | b'\t' | b'\n')) {
            i += 1;
        }
        i
    };
    let address = skip(at + 1);
    let mut i = address;
    if s.get(i) == Some(&b'<') {
        i = closing(s, i + 1, b'>', b"<\n")? + 1;
    } else {
        let mut depth = 0;
        while i < s.len() {
            match s[i] {
                _ if escapes(s, i) => i += 1,
                b'(' => {
                    depth += 1;
                    if depth > MAX_PARENS {
                        return None;
                    }
                }
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                c if c <= b' ' || c == 0x7f => break,
                _ => {}
            }
            i += 1;
        }
    }
    let address_end = i;
    let j = skip(i);
    if j > i && matches!(s.get(j), Some(b'"' | b'\'' | b'(')) {
        let (end, stop): (u8, &[u8]) = match s[j] {
            b'(' => (b')', b"("),
            quote => (quote, b""),
        };
        let k = closing(s, j + 1, end, stop)?;
        static BLANK_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"\n[ \t>]*\n"));
        if BLANK_LINE.is_match(&text[j..k]) {
            return None;
        }
        i = k + 1;
    }
    i = skip(i);
    (s.get(i) == Some(&b')')).then_some(InlineLink {
        address,
        address_end,
        end: i + 1,
    })
}

fn html_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0C | b'\r')
}

impl Markup {
    fn drop_part(&mut self, s: &Segment, i: usize, j: usize) {
        if j > i {
            self.hidden.push(s.source(i, j));
        }
    }

    /// 문단 하나를 앞에서부터 읽고 화면에 나오는 각주 부르기를 낸다. 코드, 태그, 자동 링크가 링크보다 먼저 묶인다(CommonMark).
    fn inline(
        &mut self,
        s: &Segment,
        way: &Reading,
        notes: &HashSet<String>,
    ) -> Vec<(String, usize)> {
        let text = s.text.as_str();
        let bytes = text.as_bytes();
        let mut calls = Vec::new();
        let mut open: Vec<Bracket> = Vec::new();
        // 링크를 만든 뒤 새 `[`가 열리기 전에는 링크를 만들지 않는다(cmark-gfm의 no_link_openers)
        let mut no_links = false;
        // 참이면 뒤의 백틱이 코드를 여는지 알 수 없어 모두 글자로 본다. 코드로 잘못 보면 숨은 글이 남는다
        let mut plain = false;
        let mut code = CodeTicks {
            seen: [0; MAX_BACKTICKS + 1],
            scanned: false,
        };
        // 여기까지의 맨 주소는 이미 봤다
        let mut url = 0;
        let mut i = 0;
        while i < bytes.len() {
            let rest = &bytes[i..];
            match rest[0] {
                b'\\' if rest.get(1) == Some(&b'\n') => {
                    node(&mut open, i);
                    i += 2;
                }
                b'\n' => {
                    node(&mut open, i);
                    i += 1;
                }
                _ if escapes(bytes, i) => i += 2,
                b'`' => {
                    let n = backticks(rest);
                    let size = if way.ticks != TickRule::Plain {
                        code.size(bytes, i, n)
                    } else if !plain && n <= MAX_BACKTICKS {
                        code_size(rest, n)
                    } else {
                        n
                    };
                    // 짝이 없는 백틱 뒤에서는 GitHub이 같은 길이의 둘째 코드부터 글자로 읽는다
                    plain = plain || size == n;
                    if size > n {
                        node(&mut open, i);
                    }
                    i += size;
                }
                _ if i >= url && (rest.starts_with(b"://") || rest.starts_with(b"www.")) => {
                    // GitHub은 맨 주소를 빈칸이나 `<`까지 링크로 읽어 안의 백틱을 삼킬 수 있다. 대괄호 안에서는 읽지 않는다
                    let end = rest.iter().position(|c| b" \t\n<".contains(c));
                    let end = end.unwrap_or(rest.len());
                    plain = plain || rest[..end].contains(&b'`');
                    url = i + end;
                    let mark = rest.iter().position(|c| matches!(c, b'/' | b'.'));
                    let host = text[i + mark.map_or(0, |m| m + 1)..].trim_start_matches('/');
                    let swallow = way.ticks == TickRule::Swallow
                        && open.is_empty()
                        && domain_start(host)
                        && linked_scheme(&text[..i], &text[i..]);
                    i += if swallow { end } else { 3 };
                }
                b'<' if rest.starts_with(b"<!--") => {
                    let size = inline_comment(rest);
                    if size > 4 {
                        node(&mut open, i);
                        // 화면의 HTML은 첫 `-->`에서 주석을 닫는다. 그 뒤는 HTML로 읽힌다
                        if let Some(j) = text[i + 2..i + size].find("-->") {
                            let from = i + 2 + j + 3;
                            if from < i + size {
                                self.block(&Segment {
                                    text: text[from..i + size].to_string(),
                                    at: s.at[from..i + size].to_vec(),
                                    note: s.note,
                                });
                            }
                        }
                    }
                    i += size;
                }
                b'<' => {
                    let size = self.angle(s, i);
                    if size > 1 {
                        node(&mut open, i);
                    }
                    i += size;
                }
                // `![^`는 그림이 아니라 `!` 뒤의 `[^`다
                b'!' if rest.get(1) == Some(&b'[') && rest.get(2) != Some(&b'^') => {
                    open.push(Bracket {
                        at: i + 1,
                        image: true,
                        cut: None,
                    });
                    i += 2;
                }
                b'[' => {
                    open.push(Bracket {
                        at: i,
                        image: false,
                        cut: None,
                    });
                    no_links = false;
                    i += 1;
                }
                b']' => {
                    let Some(bracket) = open.pop().filter(|b| b.image || !no_links) else {
                        i += 1;
                        continue;
                    };
                    let Some(end) = self.link(s, &bracket, i, way.defined) else {
                        let call = self.note_call(s, &bracket, &mut open, i, notes);
                        calls.extend(call);
                        i += 1;
                        continue;
                    };
                    // 링크 안에는 링크가 없다
                    if bracket.image {
                        node(&mut open, bracket.at - 1);
                    } else {
                        no_links = true;
                        node(&mut open, bracket.at);
                    }
                    i = end;
                }
                _ => i += text[i..].chars().next().map_or(1, char::len_utf8),
            }
        }
        calls
    }

    /// 링크가 아닌 대괄호를 각주 부르기로 읽는다. 화면에 나오는 부르기면 이름과 자리를 낸다.
    fn note_call(
        &mut self,
        s: &Segment,
        bracket: &Bracket,
        open: &mut [Bracket],
        end: usize,
        notes: &HashSet<String>,
    ) -> Option<(String, usize)> {
        let text = s.text.as_str();
        let start = bracket.at + 1;
        // GitHub은 `[^` 뒤에서 글자가 이어지는 데까지만 각주 이름으로 읽고 `]`까지의 나머지는 내지 않는다
        let mut read = &text[start..bracket.cut.unwrap_or(end)];
        if bracket.cut.is_some_and(|c| text.as_bytes()[c] == b'\n') {
            read = read.trim_end_matches([' ', '\t', '\x0B', '\x0C', '\r']);
        }
        let caret = NOTE_CARET.find(read)?.end();
        if read.len() == caret && bracket.cut.is_none() {
            return None;
        }
        if bracket.cut.is_some() {
            self.drop_part(s, start + read.len(), end);
        }
        node(open, bracket.at); // 각주 부르기도 글자가 아니다
        let written = &read[caret..];
        if written.is_empty() || written.contains([' ', '\t']) {
            return None;
        }
        let name = fold_case(written);
        // 각주 이름의 유니코드 빈칸 뒤 글은 화면에 나오지 않는다. 각주가 없으면 글자 그대로 보인다
        if let Some(at) = read.find(char::is_whitespace) {
            if notes.contains(&name) {
                self.drop_part(s, start + at, start + read.len());
            }
        }
        (!bracket.image && !s.note).then(|| (name, s.at[end]))
    }

    /// `i`의 `<`가 여는 것을 읽고 그 길이를 낸다.
    fn angle(&mut self, s: &Segment, i: usize) -> usize {
        let rest = &s.text[i..];
        if let Some(link) = AUTOLINK.find(rest) {
            return link.end();
        }
        if let Some(tag) = OPEN_TAG.find(rest) {
            self.html.push(s.source(i, i + tag.end()));
            self.tag(s, i, false);
            return tag.end();
        }
        if let Some(tag) = CLOSE_TAG.find(rest) {
            return tag.end();
        }
        if let Some(other) = DECLARATION.find(rest) {
            self.html.push(s.source(i, i + other.end()));
            self.drop_part(s, i, i + other.end());
            // GitHub은 `<!` 뒤가 대문자 이름과 빈칸이 아니면 글자로 읽을 수 있다. 그러면 안의 `[`가 링크를 연다
            let other = other.as_str();
            let sure = !other.starts_with("<!")
                || other.starts_with("<![CDATA[")
                || UPPER_DECLARATION.is_match(other);
            return if sure { other.len() } else { 1 };
        }
        1
    }

    /// `end`의 `]`가 닫는 것이 링크나 그림이면 그 다음 자리를 낸다. 화면에 나오지 않는 부분은 지운다.
    fn link(
        &mut self,
        s: &Segment,
        bracket: &Bracket,
        end: usize,
        defined: &HashSet<String>,
    ) -> Option<usize> {
        let text = s.text.as_str();
        let label = &text[bracket.at + 1..end];
        let inline = read_link(text, end + 1);
        let reference = LINK_LABEL.find(&text[end + 1..]).map_or("", |m| m.as_str());
        let name = reference.get(1..reference.len().saturating_sub(1));
        let name = name.filter(|n| !n.is_empty() && defined.contains(&fold_label(n)));
        if inline.is_none() && name.is_none() && !defined.contains(&fold_label(label)) {
            return None;
        }
        // 그림의 대체 글은 그림이 뜨면 화면에 나오지 않는다
        if bracket.image && spaced(label) {
            self.drop_part(s, bracket.at + 1, end);
        }
        if let Some(link) = inline {
            if spaced(&text[link.address..link.address_end]) {
                self.drop_part(s, link.address, link.end - 1);
            } else {
                // 링크 제목
                self.drop_part(s, link.address_end, link.end - 1);
            }
            return Some(link.end);
        }
        if let Some(name) = name {
            // 링크가 부르는 이름은 화면에 나오지 않는다. 빈칸이 있는 이름은 지운다
            if spaced(name) && fold_label(name) != fold_label(label) {
                self.drop_part(s, end + 1, end + 1 + reference.len());
            }
            return Some(end + 1 + reference.len());
        }
        Some(end + 1 + if reference == "[]" { 2 } else { 0 })
    }

    /// `i`의 `<`에서 연 태그를 HTML처럼 읽어 남기지 않을 속성을 지운다. `end`면 닫는 태그라 모두 지운다. 태그의 다음 자리를 낸다.
    fn tag(&mut self, s: &Segment, i: usize, end: bool) -> usize {
        let text = s.text.as_bytes();
        let until = |mut at: usize, stop: &[u8]| {
            while at < text.len() && !html_space(text[at]) && !stop.contains(&text[at]) {
                at += 1;
            }
            at
        };
        let space = |mut at: usize| {
            while at < text.len() && html_space(text[at]) {
                at += 1;
            }
            at
        };
        let name = i + 1 + usize::from(end);
        let mut at = until(name, b"/>");
        // 태그 이름의 유니코드 빈칸 뒤 글은 화면에 나오지 않는다
        if let Some(space) = s.text[name..at].find(char::is_whitespace) {
            self.hidden.push(s.source(name + space, at));
        }
        loop {
            let from = at;
            while at < text.len() && (html_space(text[at]) || text[at] == b'/') {
                at += 1;
            }
            if at >= text.len() {
                return at;
            }
            if text[at] == b'>' {
                return at + 1;
            }
            let name = at;
            at = until(at + 1, b"/>=");
            let named = String::from_utf8_lossy(&text[name..at]).to_ascii_lowercase();
            let mut done = at;
            let mut value = 0..0;
            at = space(at);
            if text.get(at) == Some(&b'=') {
                at = space(at + 1);
                if let Some(&quote @ (b'"' | b'\'')) = text.get(at) {
                    let start = at + 1;
                    at = start;
                    while at < text.len() && text[at] != quote {
                        at += 1;
                    }
                    value = start..at;
                    at = (at + 1).min(text.len());
                } else {
                    let start = at;
                    at = until(at, b">");
                    value = start..at;
                }
                done = at;
            }
            at = done;
            if end || !SHOWN_ATTRIBUTES.contains(&named.as_str()) || spaced(&s.text[value]) {
                self.hidden.push(s.source(from, done));
            }
        }
    }

    /// HTML 블록이다. 적은 HTML이 그대로 화면의 HTML이 된다.
    fn block(&mut self, s: &Segment) {
        let text = s.text.as_bytes();
        let letter = |i: usize| text.get(i).is_some_and(u8::is_ascii_alphabetic);
        let mut i = 0;
        while i < text.len() {
            let rest = &text[i..];
            if rest.starts_with(b"<!--") {
                // 주석은 `markdown_comments`가 지운다
                let Some(j) = s.text[i + 2..].find("-->") else {
                    return;
                };
                i += 2 + j + 3;
            } else if rest[0] == b'<' && letter(i + 1) {
                i = self.tag(s, i, false);
            } else if rest.starts_with(b"</") && letter(i + 2) {
                i = self.tag(s, i, true);
            } else if [b"<!", b"<?", b"</"].iter().any(|p| rest.starts_with(*p)) {
                // HTML은 `>`까지를 주석으로 읽는다
                let size = rest
                    .iter()
                    .position(|c| *c == b'>')
                    .map_or(rest.len(), |j| j + 1);
                self.hidden.push(s.source(i, i + size));
                i += size;
            } else {
                i += 1;
            }
        }
    }
}

/// 화면에 나오지 않는 각주의 줄이다. 부르지 않는 각주와 이름이 같은 둘째 각주다.
/// 남는 각주도 이름의 유니코드 빈칸 뒤 글은 지운다.
/// `called`는 각주 밖의 화면에 나오는 자리에서 부른 이름이다. 다른 각주 안에서만 부른 각주도 지운다.
/// 각주는 겹쳐 열린다. 줄의 글은 가장 안쪽 각주의 것이다. 이름이 같으면 GitHub은 먼저 닫힌 각주를 내므로 안쪽이 바깥을 이긴다.
pub(super) fn hidden_notes(
    text: &str,
    lines: &[TextLine],
    called: &HashSet<String>,
) -> Vec<Range<usize>> {
    // 각주마다의 이름
    let mut names: Vec<String> = Vec::new();
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut open: Vec<usize> = Vec::new();
    let mut close_to = |open: &mut Vec<usize>, names: &[String], depth: usize| {
        while open.len() > depth {
            if let Some(n) = open.pop() {
                first.entry(names[n].clone()).or_insert(n);
            }
        }
    };
    // 줄마다 이 줄에서 연 각주의 이름 자리와 번호, 가장 안쪽 각주
    let mut read = Vec::with_capacity(lines.len());
    for l in lines {
        let line = &text[l.span.clone()];
        let labels = opened_notes(line, l);
        close_to(&mut open, &names, l.depth.saturating_sub(labels.len()));
        let mut opened = Vec::with_capacity(labels.len());
        for label in labels {
            names.push(fold_case(&line[label.clone()]));
            open.push(names.len() - 1);
            opened.push((label, names.len() - 1));
        }
        read.push((opened, open.last().copied()));
    }
    close_to(&mut open, &names, 0);
    let shown = |n: usize| called.contains(&names[n]) && first.get(&names[n]) == Some(&n);

    let mut out = Vec::new();
    for (l, (opened, inner)) in lines.iter().zip(read) {
        let line = &text[l.span.clone()];
        for (label, n) in &opened {
            if let Some(at) = line[label.clone()].find(char::is_whitespace) {
                out.push(l.span.start + label.start + at..l.span.start + label.end);
            }
            // 화면에 없는 바깥 각주는 머리만 지운다. 뒤의 글은 안쪽 각주의 것이다
            if !shown(*n) && Some(*n) != inner {
                let head = label.start - "[^".len()..label.end + "]:".len();
                out.push(l.span.start + head.start..l.span.start + head.end);
            }
        }
        if inner.is_none_or(shown) {
            continue;
        }
        let from = opened
            .last()
            .map_or(0, |(label, _)| label.start - "[^".len());
        if from < line.len() {
            out.push(l.span.start + from..l.span.end);
        }
    }
    out
}

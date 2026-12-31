//! 올릴 변경이 열린 검토 요청이나 올라온 브랜치와 같은 줄을 바꾸는지 본다.
//!
//! 갈라진 때가 저마다 달라 줄 번호를 그대로 견줄 수 없다. 모두 지금 base의 줄로 옮긴 뒤에 견준다.
//! 남의 것에서 글로 옮기는 것은 검토 요청의 번호와 브랜치 이름뿐이다. 제목과 본문은 읽지 않는다.

use std::collections::BTreeMap;

use super::diff::{code_span, heads, lines, Kind};

/// 사이에 낀 바뀌지 않은 줄이 이보다 많으면 다른 곳으로 본다.
const NEAR: usize = 3;
/// 검토 요청의 본문이 길어지지 않게 늘어놓는 수를 줄인다. 넘는 것은 수로 적는다.
const MAX_OTHERS: usize = 20;
const MAX_FILES: usize = 5;
const MAX_SPANS: usize = 3;
/// 절이 이 바이트를 넘으면 나머지 상대는 수로만 적는다. GitHub은 본문이 65,536자를 넘으면 PR을 받지 않는다.
const MAX_NOTE: usize = 8000;

/// 바꾼 줄의 자리. `start` 줄 뒤부터 `end` 줄까지이고, 줄을 끼워 넣기만 했으면 둘이 같다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
}

impl Span {
    /// `@@ -10,5 +10,7 @@`의 `-10,5`를 읽는다.
    fn read(hunk: &str) -> Option<Span> {
        let old = hunk.strip_prefix("@@ -")?.split(' ').next()?;
        let (at, count) = old.split_once(',').unwrap_or((old, "1"));
        let (at, count): (usize, usize) = (at.parse().ok()?, count.parse().ok()?);
        let start = if count == 0 { at } else { at.checked_sub(1)? };
        let end = start.checked_add(count)?;
        Some(Span { start, end })
    }

    fn near(self, other: Span) -> bool {
        let gap = |a: Span, b: Span| b.start.saturating_sub(a.end);
        gap(self, other).max(gap(other, self)) <= NEAR
    }

    fn text(self) -> String {
        match (self.start, self.end) {
            (0, 0) => "맨 앞".into(),
            (start, end) if start == end => format!("{start}줄 뒤"),
            (start, end) if start + 1 == end => format!("{end}줄"),
            (start, end) => format!("{}~{end}줄", start + 1),
        }
    }
}

struct Hunk<'a> {
    old: Span,
    added: Vec<&'a str>,
}

enum Edit<'a> {
    Lines(Vec<Hunk<'a>>),
    /// 이진 파일이거나 속성(`-diff`)으로 내용을 가린 파일
    Whole,
}

/// 파일마다 바뀐 곳. 이름은 바뀌기 전의 것이다.
pub struct Changes<'a>(BTreeMap<String, Edit<'a>>);

impl<'a> Changes<'a> {
    /// 문맥 줄이 없는(`-U0`) diff를 읽는다. 읽지 못한 줄이 있으면 그 줄이 오류다.
    pub fn read(diff: &'a str) -> Result<Changes<'a>, String> {
        let heads = heads(diff);
        if let Some(line) = heads.iter().find_map(|h| h.unreadable) {
            return Err(line.into());
        }
        let mut heads = heads.into_iter();
        let mut files: Vec<(String, Option<Edit>)> = Vec::new();
        for (kind, line) in lines(diff) {
            if kind == Kind::File {
                let name = heads.next().map(|h| h.from).unwrap_or_default();
                files.push((name, None));
                continue;
            }
            let Some((_, edit)) = files.last_mut() else {
                continue;
            };
            match (kind, &mut *edit) {
                (Kind::Hunk, _) => {
                    let old = Span::read(line).ok_or(line)?;
                    let hunk = Hunk {
                        old,
                        added: Vec::new(),
                    };
                    match edit {
                        Some(Edit::Lines(hunks)) => hunks.push(hunk),
                        _ => *edit = Some(Edit::Lines(vec![hunk])),
                    }
                }
                (Kind::Added, Some(Edit::Lines(hunks))) => {
                    hunks.iter_mut().last().ok_or(line)?.added.push(line);
                }
                (Kind::Other, None) if line.starts_with("Binary files ") => {
                    *edit = Some(Edit::Whole);
                }
                _ => {}
            }
        }
        // 내용이 그대로인 것(모드, 이름만 바꾼 것)은 겹칠 줄이 없다
        let edited = files.into_iter().filter_map(|(name, e)| Some((name, e?)));
        Ok(Changes(edited.collect()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn files(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }

    /// 바뀐 곳을 지금 base의 줄로 옮긴다. `base`는 같은 갈림점에서 지금 base까지의 변경이다.
    /// base에 똑같이 들어간 조각은 뺀다. squash로 병합하고 남은 브랜치가 여기서 빠진다.
    pub fn on_base(&self, base: &Changes) -> Places {
        let place = |(name, edit): (&String, &Edit)| {
            let place = match (edit, base.0.get(name)) {
                (Edit::Whole, _) | (_, Some(Edit::Whole)) => Place::Whole,
                (Edit::Lines(hunks), None) => Place::Lines(hunks.iter().map(|h| h.old).collect()),
                (Edit::Lines(hunks), Some(Edit::Lines(base))) => {
                    let same = |h: &Hunk| base.iter().any(|b| b.old == h.old && b.added == h.added);
                    let left = hunks.iter().filter(|h| !same(h));
                    Place::Lines(left.map(|h| moved(h.old, base)).collect())
                }
            };
            let none = matches!(&place, Place::Lines(spans) if spans.is_empty());
            (!none).then(|| (name.clone(), place))
        };
        Places(self.0.iter().filter_map(place).collect())
    }
}

/// `span`을 `base`의 조각들이 들어간 뒤의 줄로 옮긴다. 같은 줄을 고친 조각이 있으면 그 조각이 쓴 줄까지 넓힌다.
fn moved(span: Span, base: &[Hunk]) -> Span {
    let Span { mut start, mut end } = span;
    // 앞선 조각들이 더한 줄과 지운 줄
    let (mut start_added, mut start_removed) = (0, 0);
    let (mut end_added, mut end_removed) = (0, 0);
    for Hunk { old, added } in base {
        let removed = old.end - old.start;
        if old.end <= span.start {
            start_added += added.len();
            start_removed += removed;
        } else if old.start >= span.end {
            break;
        } else {
            start = start.min(old.start);
            end = end.max(old.end);
        }
        end_added += added.len();
        end_removed += removed;
    }
    Span {
        start: start + start_added - start_removed,
        end: end + end_added - end_removed,
    }
}

enum Place {
    Lines(Vec<Span>),
    Whole,
}

/// 파일마다 바뀐 곳을 지금 base의 줄로 적은 것이다.
pub struct Places(BTreeMap<String, Place>);

/// 두 변경이 가까운 파일 하나다.
#[derive(Debug, PartialEq, Eq)]
pub struct Near {
    path: String,
    /// 올릴 변경의 자리. 줄로 견줄 수 없는 파일이면 비어 있다
    spans: Vec<Span>,
}

impl Places {
    pub fn near(&self, theirs: &Places) -> Vec<Near> {
        let near = |(path, mine): (&String, &Place)| {
            let spans = match (mine, theirs.0.get(path)?) {
                (Place::Lines(mine), Place::Lines(theirs)) => {
                    let close = |m: &&Span| theirs.iter().any(|t| m.near(*t));
                    let spans: Vec<Span> = mine.iter().filter(close).copied().collect();
                    if spans.is_empty() {
                        return None;
                    }
                    spans
                }
                _ => Vec::new(),
            };
            let path = path.clone();
            Some(Near { path, spans })
        };
        self.0.iter().filter_map(near).collect()
    }
}

impl Near {
    fn text(&self) -> String {
        let place = if self.spans.is_empty() {
            "(줄로 견줄 수 없는 파일)".into()
        } else {
            capped(self.spans.iter().map(|s| s.text()), MAX_SPANS)
        };
        format!("{} {place}", code_span(&self.path))
    }
}

/// 견준 상대다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Other {
    Request(i64),
    Branch(String),
}

impl Other {
    fn text(&self) -> String {
        match self {
            Other::Request(number) => format!("PR #{number}"),
            Other::Branch(name) => format!("브랜치 {}", code_span(name)),
        }
    }
}

/// 상대들을 한 줄로 늘어놓는다.
pub fn others<'a>(list: impl Iterator<Item = &'a Other>) -> String {
    capped(list.map(Other::text), MAX_OTHERS)
}

fn capped(list: impl Iterator<Item = String>, max: usize) -> String {
    let mut list: Vec<String> = list.collect();
    let more = list.len().saturating_sub(max);
    list.truncate(max);
    let mut text = list.join(", ");
    if more > 0 {
        text += &format!(" 외 {more}개");
    }
    text
}

/// 견준 결과다.
#[derive(Default)]
pub struct Overlaps {
    pub found: Vec<(Other, Vec<Near>)>,
    /// 확인하지 못한 것과 그 까닭
    pub unseen: Vec<String>,
}

impl Overlaps {
    /// 검토 요청 본문에 넣는 절이다. 겹친 것도 확인하지 못한 것도 없으면 빈 글이다.
    pub fn note(&self) -> String {
        if self.found.is_empty() && self.unseen.is_empty() {
            return String::new();
        }
        let mut note = "## 겹치는 변경\n".to_string();
        if !self.found.is_empty() {
            note += &format!(
                "\n아래 변경이 같은 줄({NEAR}줄 이내)을 바꾸는 중입니다. 충돌할 수 있으니 병합 순서를 정해 주세요. \
                줄 번호는 지금 base의 것입니다.\n\n"
            );
        }
        let mut told = 0;
        for (other, near) in self.found.iter().take(MAX_OTHERS) {
            if note.len() > MAX_NOTE {
                break;
            }
            told += 1;
            let files = capped(near.iter().map(Near::text), MAX_FILES);
            note += &format!("- {}: {files}\n", other.text());
        }
        let more = self.found.len() - told;
        if more > 0 {
            note += &format!("- 그 밖 {more}개\n");
        }
        if !self.unseen.is_empty() {
            note += "\n확인 못 함\n\n";
        }
        for why in &self.unseen {
            note += &format!("- {why}\n");
        }
        note.trim_end().into()
    }

    /// 결과와 알림에 넣는 글이다. 본문과 같은 때에 비어 있다.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.found.is_empty() {
            let list = others(self.found.iter().map(|(other, _)| other));
            parts.push(format!("겹치는 변경: {list}"));
        }
        if !self.unseen.is_empty() {
            let list = self.unseen.join(", ");
            parts.push(format!("겹치는 변경 확인 못 함: {list}"));
        }
        parts.join(" / ")
    }
}

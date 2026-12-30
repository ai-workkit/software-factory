//! 적은 허용 경로를 읽지 못한 일감을 알아본다. Go `internal/pipeline/scopetrace.go`와 같다.

use std::ops::Range;
use std::sync::LazyLock;

use gocompat::gofmt::to_lower;
use redact::hidden::strip_spans;
use regex::Regex;

use super::blocks::{all_prose_lines, prose_lines_as, read_lines_as, BLOCK_WAYS};
use super::comments::{markdown_comments, COMMENT_CLOSE};
use super::hidden::normalize_newlines;
use super::re;
use super::spec::{is_heading, read_allowed_paths, section_items};

/// 허용 경로를 적은 흔적이 있는데 읽은 패턴이 없다는 항목이다. 이 항목이 있는 일감은 `allowed_path_problem`이 멈춘다.
pub(super) const UNREAD_SCOPE_ITEM: &str = "고쳐도 되는 경로: (읽지 못함)";
pub(super) const UNREAD_SCOPE_SECTION: &str = "## 범위\n\n- 고쳐도 되는 경로: (읽지 못함)\n\n";

/// 그 사유와 올바른 형식이다.
pub(super) const UNREAD_SCOPE_PROBLEM: &str = "허용 경로를 적은 것으로 보이는데 읽은 패턴이 없습니다. 제목에 `범위`나 `scope`가 든 절에 ``- 고쳐도 되는 경로: `docs/`, `README.md` `` 모양의 목록 항목으로, 경로를 백틱으로 감싸 적어 주세요. 경로를 제한하지 않으려면 그 줄을 지워 주세요.";

/// 허용 경로의 이름으로 보는 말이다. 빈칸을 빼고 소문자로 견준다.
const SCOPE_LABELS: [&str; 17] = [
    "고쳐도되는경로",
    "고쳐도되는파일",
    "고칠수있는경로",
    "수정가능한경로",
    "수정가능경로",
    "수정가능한파일",
    "수정할수있는경로",
    "수정해도되는경로",
    "변경가능한경로",
    "변경가능경로",
    "변경해도되는경로",
    "허용경로",
    "허용된경로",
    "allowedpaths",
    "allowedpath",
    "allowedfiles",
    "editablepaths",
];

/// 이름 앞에 올 수 있는 표시다. 주석 머리, Jira 매크로, HTML 태그, 체크박스, 번호, 마크다운과 괄호 기호.
static LABEL_LEAD: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"^(?:<!|\{[^{}]*\}|<[^<>]*>|\[x?\]|[0-9]+[.)]|[>#*+_~|\\"'`「」『』【】\[\]()（）•·▶■□●○※-])+"#,
    )
});
static LABEL_NOTE: LazyLock<Regex> = LazyLock::new(|| re(r"^[(（][^()（）]*[)）]"));
/// 이름 뒤의 글에 경로를 적은 것으로 보이는 글자다.
static PATH_LIKE: LazyLock<Regex> = LazyLock::new(|| re(r"[/*`]|\.[a-z]"));
static HANGUL: LazyLock<Regex> = LazyLock::new(|| re(r"^\p{Hangul}"));
/// 목록 항목의 머리다.
static ITEM_MARKER: LazyLock<Regex> = LazyLock::new(|| re(r"^[ \t]*(?:[-*+]|[0-9]+[.)])[ \t]+"));
/// 양식 항목의 이름 앞에 올 수 있는 체크박스와 굵게, 기울임, 취소선 표시다. 빈칸을 뺀 꼴에서 본다.
static TEMPLATE_LEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\[x?\])?[*_~]*"));
/// 일감 양식에서 허용 경로 항목 뒤에 오는 항목의 이름이다. 빈칸을 뺀 꼴이다.
const TEMPLATE_NAMES: [&str; 2] = ["범위밖", "보호경로"];

/// 이름 바로 뒤에서 닫는 기호다.
const LABEL_CLOSERS: [char; 10] = ['*', '_', '~', '`', '"', '\'', '」', '』', '】', ']'];

/// 코드 블록 밖의 줄에 허용 경로를 적은 흔적이 있는지다. 절과 목록 모양은 보지 않고 각주도 본다.
/// 숨은 글을 지우기 전의 원문을 넣는다.
fn scope_written(raw: &str, github: bool) -> bool {
    all_prose_lines(&normalize_newlines(raw), github).any(names_scope)
}

/// 줄이 허용 경로를 적는 꼴인지다. 이름이 줄 머리(표시는 뺌)에 있으면 뒤가 비었거나, 쌍점이나 표의 칸이 오거나,
/// 경로처럼 보이는 글이 와야 한다. 줄 가운데의 이름은 따옴표와 백틱이 앞에 없고 뒤가 쌍점이거나 「는 …경로」일 때만 본다.
/// 이름을 말하기만 하는 문장(「…경로를 읽는다」)은 세지 않는다.
fn names_scope(line: &str) -> bool {
    let s = compact(line);
    let head = LABEL_LEAD.replace(&s, "");
    SCOPE_LABELS.iter().any(|label| {
        head.strip_prefix(label)
            .is_some_and(|rest| writes_paths(rest, true))
            || s.split_once(label).is_some_and(|(before, rest)| {
                !before.contains(['`', '"', '\'', '「', '『']) && writes_paths(rest, false)
            })
    })
}

/// 이름을 견줄 때의 꼴이다. 폭 없는 문자와 빈칸을 빼고 소문자로 바꾼다.
fn compact(line: &str) -> String {
    let visible = strip_spans(line, Vec::new());
    let joined: String = visible.split_whitespace().collect();
    to_lower(&joined)
}

/// 이름 뒤의 글 `rest`가 경로를 적는 꼴인지다. `head`는 이름이 줄 머리에 있었는지다.
fn writes_paths(rest: &str, head: bool) -> bool {
    let rest = rest.trim_start_matches(LABEL_CLOSERS);
    let rest = LABEL_NOTE.replace(rest, "");
    let rest = rest.trim_start_matches(LABEL_CLOSERS);
    let rest = rest.strip_prefix('들').unwrap_or(rest); // 복수형
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return head;
    };
    match first {
        ':' | '：' => true,
        '은' | '는' => {
            let tail = chars.as_str();
            let listed = head
                && (tail.ends_with([':', '：']) || tail.contains("다음") || tail.contains("아래"));
            PATH_LIKE.is_match(tail) || listed
        }
        _ => {
            head && (matches!(first, '=' | '|')
                || !HANGUL.is_match(rest) && PATH_LIKE.is_match(rest))
        }
    }
}

/// 범위 절에 「고쳐도 되는 경로」나 allowed paths로 시작하는 목록 항목이 있는지다. 이름 앞의 표시와 빈칸은 빼고 보고,
/// 이름 뒤의 모양은 보지 않는다.
fn lists_scope(body: &str, github: bool) -> bool {
    section_items(prose_lines_as(body, github)).any(|item| {
        let s = compact(&item);
        let head = LABEL_LEAD.replace(&s, "");
        head.starts_with("고쳐도되는경로") || head.starts_with("allowedpaths")
    })
}

/// 채우지 않은 양식의 항목을 빈 줄로 바꾼다. 적지 않은 것으로 보는 이름만의 목록 항목이다(`unfilled`).
fn drop_name_only(body: &str, github: bool) -> String {
    let text = normalize_newlines(body);
    let lines = read_lines_as(&text, github);
    let comments: Vec<Range<usize>> = markdown_comments(&text, &lines)
        .into_iter()
        .map(|c| c.span)
        .collect();
    let mut out: Vec<&str> = text.split('\n').collect();
    for (i, l) in lines.iter().enumerate() {
        let item = &text[l.span.clone()];
        if !name_only(item) {
            continue;
        }
        let around = comment_around(&text, &comments, l.span.end);
        let rest = lines[i + 1..].iter().map(|l| l.span.clone());
        if unfilled(&text, rest, item, around) {
            out[i] = "";
        }
    }
    out.join("\n")
}

/// `at`이 건너뛰는 주석(`skipped_comment`) 안이면 그 주석의 끝이다. 아니면 0이다.
fn comment_around(text: &str, comments: &[Range<usize>], at: usize) -> usize {
    comments
        .iter()
        .filter(|c| c.contains(&at))
        .filter_map(|c| {
            let line = text[..c.start].rfind('\n').map_or(0, |n| n + 1);
            skipped_comment(text, line)
        })
        .find(|&end| at < end)
        .unwrap_or(0)
}

/// `at`에서 시작하는 줄이 건너뛰는 주석을 열면 그 주석의 끝이다. 빈칸 세 개 이하 뒤에서 `<!--`로 열고,
/// 처음 나오는 `-->` 뒤에 그 줄의 빈칸만 있어야 한다. 숨은 글을 지우기 전의 원문을 본다.
/// HTML은 `--!>`에서도 주석을 닫으므로 그것이 든 주석은 건너뛰지 않는다.
fn skipped_comment(text: &str, at: usize) -> Option<usize> {
    let open = text.len() - text[at..].trim_start_matches(' ').len();
    if open - at > 3 || !text[open..].starts_with("<!--") {
        return None;
    }
    // `<!-->`는 여는 기호의 `--`에서 닫힌다
    let from = open + "<!".len();
    let end = from + text[from..].find(COMMENT_CLOSE)? + COMMENT_CLOSE.len();
    let tail = text[end..].split('\n').next().unwrap_or_default();
    (tail.trim_matches([' ', '\t', '\r']).is_empty() && !text[open..end].contains("--!>"))
        .then_some(end)
}

/// 이름만의 항목 `item` 뒤에 값이 없는지다. 뒷줄 `rest`에서 빈 줄과 건너뛰는 주석을 지난 첫 글이 없거나, 제목이거나,
/// 양식의 다음 항목이어야 한다. 제목과 항목은 `item`보다 깊지 않아야 한다. 그 밖의 글은 경로처럼 보이지 않아도 적은 것이다.
/// 제목과 항목은 보이지 않는 문자를 빼지 않은 원문 줄에서 본다. 그 문자가 앞에 붙은 줄은 GitHub 화면에서 글로 나온다.
/// `around`는 `item`이 든 주석의 끝이다. 그 주석의 뒷줄은 `item`에게 글이고 닫는 기호만 뺀다.
fn unfilled(
    text: &str,
    rest: impl Iterator<Item = Range<usize>>,
    item: &str,
    around: usize,
) -> bool {
    let mut skip = 0; // 건너뛰는 주석의 끝
    for l in rest {
        if l.start < skip {
            continue;
        }
        let mut end = l.end;
        if l.start < around {
            let closer = around - COMMENT_CLOSE.len();
            if l.end >= closer {
                end = closer.max(l.start);
            }
        } else if let Some(close) = skipped_comment(text, l.start) {
            skip = close;
            continue;
        }
        let line = &text[l.start..end];
        if strip_spans(line, Vec::new()).trim().is_empty() {
            continue;
        }
        return indent(line) <= indent(item)
            && (is_heading(line.trim_start_matches([' ', '\t'])) || template_item(line));
    }
    true
}

/// 줄이 양식의 `범위 밖`이나 `보호 경로` 항목인지다. 이름 뒤에는 아무것도 없거나 쌍점이 와야 한다.
fn template_item(line: &str) -> bool {
    let Some(marker) = ITEM_MARKER.find(line) else {
        return false;
    };
    let s = compact(&line[marker.end()..]);
    let head = TEMPLATE_LEAD.replace(&s, "");
    TEMPLATE_NAMES.iter().any(|name| {
        head.strip_prefix(name).is_some_and(|rest| {
            let rest = rest.trim_start_matches(['*', '_', '~']);
            rest.is_empty() || rest.starts_with([':', '：'])
        })
    })
}

/// 줄이 허용 경로의 이름만 적은 목록 항목인지다. 이름 뒤에는 닫는 기호, 복수형 `들`, 쌍점만 올 수 있다.
fn name_only(line: &str) -> bool {
    if !ITEM_MARKER.is_match(line) {
        return false;
    }
    let s = compact(line);
    let head = LABEL_LEAD.replace(&s, "");
    SCOPE_LABELS.iter().any(|label| {
        head.strip_prefix(label).is_some_and(|rest| {
            let rest = rest.trim_start_matches(LABEL_CLOSERS);
            let rest = rest.strip_prefix('들').unwrap_or(rest);
            rest.trim_start_matches(|c| LABEL_CLOSERS.contains(&c) || matches!(c, ':' | '：'))
                .is_empty()
        })
    })
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// `raw`에 허용 경로를 적은 흔적(범위 절의 항목 포함)이 있는데 `clean`에서 읽은 패턴도 문제도 없으면 `UNREAD_SCOPE_SECTION`을 앞에 붙인다.
/// 그대로 두면 적지 않은 일감과 같아 범위를 검사하지 않고 돈다.
pub(super) fn keep_unread(raw: &str, clean: String) -> String {
    let (paths, problem) = read_allowed_paths(&clean);
    // 흔적은 블록을 읽는 어느 방식에서 보여도 있는 것으로 본다
    let written = BLOCK_WAYS.iter().any(|&github| {
        let filled = drop_name_only(raw, github);
        scope_written(&filled, github)
            || lists_scope(&filled, github)
            || lists_scope(&drop_name_only(&clean, github), github)
    });
    if !paths.is_empty() || problem.is_some() || !written {
        return clean;
    }
    UNREAD_SCOPE_SECTION.to_string() + &clean
}

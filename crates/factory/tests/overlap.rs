//! 겹치는 변경의 판정. git을 부르지 않고 `git diff -U0`의 글만 준다. 원격까지 가는 길은 `tests/pipeline.rs`가 본다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use factory::judge::overlap::{Changes, Other, Overlaps};

/// `path` 하나를 고친 diff다. `hunks`는 `@@` 줄의 자리와 `|`로 이은 더한 줄이다.
fn diff(path: &str, hunks: &[(&str, &str)]) -> String {
    let mut out =
        format!("diff --git a/{path} b/{path}\nindex 1..2 100644\n--- a/{path}\n+++ b/{path}\n");
    for (at, added) in hunks {
        let added: Vec<&str> = added.split('|').filter(|l| !l.is_empty()).collect();
        out += &format!("@@ -{at} +1,{} @@\n", added.len());
        out.extend(added.iter().map(|line| format!("+{line}\n")));
    }
    out
}

/// 올릴 변경과 상대의 변경이 겹친 자리를 본문의 글로 준다. 둘 다 base의 변경만큼 옮긴다.
fn told(mine: &str, theirs: &str, base: &str) -> String {
    let (mine, theirs) = (Changes::read(mine).unwrap(), Changes::read(theirs).unwrap());
    let (none, base) = (Changes::read("").unwrap(), Changes::read(base).unwrap());
    let near = mine.on_base(&none).near(&theirs.on_base(&base));
    if near.is_empty() {
        return String::new();
    }
    let all = Overlaps {
        found: vec![(Other::Request(1), near)],
        unseen: Vec::new(),
    };
    let note = all.note();
    note.rsplit("- PR #1: ").next().unwrap().trim().to_string()
}

#[test]
fn lines_are_compared_on_the_base_of_now() {
    let mine = diff("a", &[("20,2", "x")]);
    let one =
        |at: &str, base: &[(&str, &str)]| told(&mine, &diff("a", &[(at, "y")]), &diff("a", base));
    let near = "`a` 20~21줄";
    for (at, base, want) in [
        // 사이에 낀 줄이 셋이면 가깝고 넷이면 멀다
        ("25", &[] as &[(&str, &str)], near),
        ("26", &[], ""),
        ("16", &[], near),
        ("15", &[], ""),
        // 끼워 넣기만 한 자리
        ("24,0", &[], near),
        ("25,0", &[], ""),
        ("16,0", &[], near),
        ("15,0", &[], ""),
        // 갈라진 뒤 앞쪽에 세 줄이 늘었거나 줄었다
        ("17", &[("3,0", "1|2|3")], near),
        ("26", &[("3,3", "")], near),
        ("20", &[("3,8", "")], ""),
        // 뒤쪽의 변경은 자리를 옮기지 않는다
        ("20", &[("30,0", "1|2|3|4|5")], near),
        // 같은 줄을 base가 다르게 고쳤으면 base가 쓴 줄 전체다
        ("10", &[("8,4", "1|2|3|4|5|6|7|8|9")], near),
        // base에 똑같이 들어갔으면 뺀다
        ("20", &[("20", "y")], ""),
        ("20", &[("20", "z")], near),
    ] {
        assert_eq!(one(at, base), want, "{at} {base:?}");
    }
}

#[test]
fn only_changed_content_counts() {
    let mine = diff("a", &[("1", "x")]);
    let mode = "diff --git a/a b/a\nold mode 100644\nnew mode 100755\n";
    assert!(Changes::read(mode).unwrap().is_empty());
    assert_eq!(told(&mine, mode, ""), "");
    assert_eq!(told(&mine, &diff("b", &[("1", "y")]), ""), "");
    // 더한 줄의 내용이 hunk나 이진 파일의 머리처럼 보여도 내용이다
    let odd = diff("a", &[("9", "@@ -1 +1 @@|Binary files a/a and b/a differ")]);
    assert_eq!(told(&mine, &odd, ""), "");
    let binary = "diff --git a/a b/a\nindex 1..2 100644\nBinary files a/a and b/a differ\n";
    assert_eq!(told(&mine, binary, ""), "`a` (줄로 견줄 수 없는 파일)");
    for broken in ["diff --git x y\n", "diff --git a/a b/a\n@@ 엉뚱한 줄\n"] {
        assert!(Changes::read(broken).is_err(), "{broken}");
    }
}

/// GitHub은 본문이 65,536자를 넘으면 PR을 받지 않는다. 겹친 것이 아무리 많아도 올리기를 막지 않게 한다.
#[test]
fn a_long_list_is_cut() {
    let paths: Vec<String> = (0..9)
        .map(|n| format!("{n}{}", "가".repeat(1300)))
        .collect();
    let many = |p: &String| diff(p, &[("1", "x"), ("9", "x"), ("19", "x"), ("29", "x")]);
    let text: String = paths.iter().map(many).collect();
    let near = || {
        let none = Changes::read("").unwrap();
        let mine = Changes::read(&text).unwrap().on_base(&none);
        mine.near(&mine)
    };
    let all = Overlaps {
        found: (0..200)
            .map(|n| (Other::Branch(format!("{n}-{}", "b".repeat(200))), near()))
            .collect(),
        unseen: vec!["열린 PR 목록을 읽지 못함".into()],
    };
    let note = all.note();
    assert!(note.chars().count() < 20_000, "{}", note.chars().count());
    assert!(note.contains("1줄, 9줄, 19줄 외 1개"), "{note}");
    assert!(note.contains(" 외 4개\n"), "{note}");
    assert!(note.contains("\n- 그 밖 "), "{note}");
    assert!(note.ends_with("- 열린 PR 목록을 읽지 못함"), "{note}");
    let line = all.summary();
    assert!(
        line.contains(" 외 180개 / 겹치는 변경 확인 못 함: "),
        "{line}"
    );
}

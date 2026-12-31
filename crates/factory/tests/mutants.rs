//! 바뀐 줄의 변이 시험의 판정: 도구의 보고서 읽기, 설정, 끄는 표시. 도구를 부르지 않는다.
//! 견본은 cargo-mutants 27.1.0과 gremlins 0.10.2가 실제로 쓴 보고서에서 쓰는 칸만 남긴 것이다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::time::Duration;

use factory::config::{Mutants, RepoConfig};
use factory::judge::diff::files_adding;
use factory::judge::mutants::{Found, Mutant, Report, Tool};
use serde_json::json;

fn cargo(outcomes: &[(&str, &str)]) -> String {
    let mutant = |(summary, change): &(&str, &str)| {
        json!({
            "scenario": {"Mutant": {
                "name": format!("src/lib.rs:3:7: {change}"),
                "file": "src/lib.rs",
                "span": {"start": {"line": 3, "column": 7}},
            }},
            "summary": summary,
        })
    };
    let mut all = vec![json!({"scenario": "Baseline", "summary": "Success"})];
    all.extend(outcomes.iter().map(mutant));
    json!({ "outcomes": all }).to_string()
}

fn gremlins(mutations: serde_json::Value, walked: bool) -> String {
    json!({
        "files": [{"file_name": "a.go", "mutations": mutations}],
        "diff": {"base": "HEAD", "files": [
            {"file_name": "a.go", "walked": walked},
            {"file_name": "a_test.go", "walked": false},
        ]},
    })
    .to_string()
}

fn survivor(file: &str, line: u64, what: &str) -> Mutant {
    Mutant {
        file: file.into(),
        line,
        what: what.into(),
    }
}

#[test]
fn cargo_mutants_reports_become_one_shape() {
    let report = cargo(&[
        ("CaughtMutant", "replace f -> bool with true"),
        ("MissedMutant", "replace > with >= in f"),
        ("Unviable", "replace f -> bool with Default::default()"),
        ("Timeout", "replace += with *= in f"),
    ]);
    // 시간 초과가 있으면 살아남은 것이 있어도 3으로 끝난다
    let found = Tool::CargoMutants.read(3, Some(&report)).unwrap();
    let want = Found {
        caught: 1,
        survived: vec![survivor("src/lib.rs", 3, "replace > with >= in f")],
        undecided: 1,
        unseen: Vec::new(),
    };
    assert_eq!(found, want);
    // 바뀐 줄에 변이가 없으면 보고서를 쓰지 않고 0으로 끝난다
    assert_eq!(Tool::CargoMutants.read(0, None), Ok(Found::default()));
}

#[test]
fn gremlins_reports_become_one_shape() {
    let mutations = json!([
        {"status": "KILLED", "line": 6, "type": "CONDITIONALS_NEGATION"},
        {"status": "LIVED", "line": 6, "type": "CONDITIONALS_BOUNDARY",
         "original": "\tif a > 10 {", "mutated": "\tif a >= 10 {"},
        {"status": "NOT COVERED", "line": 12, "type": "ARITHMETIC_BASE"},
        {"status": "SKIPPED", "reason": "not_in_diff", "line": 3, "type": "ARITHMETIC_BASE"},
        {"status": "SKIPPED", "reason": "suppressed", "line": 4, "type": "ARITHMETIC_BASE"},
        {"status": "NOT VIABLE", "line": 6, "type": "ARITHMETIC_BASE"},
        {"status": "TIMED OUT", "line": 7, "type": "ARITHMETIC_BASE"},
        {"status": "처음 보는 결말", "line": 7, "type": "ARITHMETIC_BASE"},
    ]);
    let found = Tool::Gremlins.read(0, Some(&gremlins(mutations, true)));
    let want = Found {
        caught: 1,
        survived: vec![
            survivor("a.go", 6, "`if a > 10 {` → `if a >= 10 {`"),
            survivor("a.go", 12, "ARITHMETIC_BASE (테스트가 이 줄을 지나지 않음)"),
        ],
        undecided: 2,
        unseen: Vec::new(),
    };
    assert_eq!(found, Ok(want));
    // 빌드 태그 등으로 도구가 보지 않은 파일은 드러낸다. 테스트 파일은 원래 보지 않는다
    let found = Tool::Gremlins.read(0, Some(&gremlins(json!([]), false)));
    assert_eq!(found.unwrap().unseen, ["a.go"]);
}

/// 도구가 못 돈 것을 「살아남은 변이 없음」으로 읽지 않는다.
#[test]
fn a_broken_run_is_unknown_not_clean() {
    let clean = cargo(&[("CaughtMutant", "x")]);
    for (tool, code, report) in [
        (Tool::CargoMutants, 127, None),
        (Tool::CargoMutants, 4, Some(clean.as_str())),
        (Tool::CargoMutants, 1, None),
        (Tool::CargoMutants, 70, Some(clean.as_str())),
        (Tool::CargoMutants, 2, None),
        (Tool::CargoMutants, 2, Some(clean.as_str())),
        (Tool::CargoMutants, 0, Some("{")),
        (Tool::CargoMutants, 0, Some("{}")),
        (Tool::Gremlins, 0, None),
        (Tool::Gremlins, 0, Some("{}")),
        (Tool::Gremlins, 1, None),
        (Tool::Gremlins, 20, None),
        (Tool::Gremlins, 127, None),
    ] {
        let read = tool.read(code, report);
        assert!(read.is_err(), "{tool:?} {code} {report:?}: {read:?}");
        let mut all = Report::default();
        all.add(read);
        assert!(!all.clean());
        assert!(all.summary().contains("확인 못 함"), "{}", all.summary());
    }
}

#[test]
fn many_survivors_are_cut_with_a_count() {
    let mut report = Report::default();
    report.found.survived = (0..23).map(|n| survivor("a.go", n, "x")).collect();
    let text = report.survivors();
    assert_eq!(text.lines().count(), 21);
    assert!(text.ends_with("- 그 밖에 3개"), "{text}");
    assert!(report.summary().contains("살아남은 변이 23개"));
}

#[test]
fn marks_that_silence_a_tool_are_found_only_in_added_source_lines() {
    let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,3 @@\n \
        #[mutants::skip]\n-#[mutants::skip]\n+use crate::mutants::Report;\n+fn a() {}\n\
        diff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1 +1,2 @@\n fn b() {}\n\
        +#[cfg_attr(test, mutants :: skip)]\n\
        diff --git a/tests/c.rs b/tests/c.rs\n--- a/tests/c.rs\n+++ b/tests/c.rs\n@@ -1 +1,2 @@\n fn c() {}\n\
        +#[mutants::skip]\n";
    let tool = Tool::CargoMutants;
    let found = files_adding(diff, tool.mark(), |f| tool.covers(f));
    assert_eq!(found, ["src/b.rs"]);
}

#[test]
fn settings_turn_it_on_only_when_written_right() {
    let parse = |tail: &str| RepoConfig::parse(&format!("verify: [\"true\"]\n{tail}"));
    let off = parse("").unwrap().mutants;
    assert_eq!(off, Mutants::default());
    assert!(off.tools.is_empty());

    let on = parse("mutants: {tools: [gremlins, cargo-mutants, gremlins]}").unwrap();
    assert_eq!(on.mutants.tools, [Tool::Gremlins, Tool::CargoMutants]);
    assert_eq!(on.mutants.limit(), Duration::from_secs(600));
    let on = parse("mutants: {tools: [gremlins], minutes: 3}").unwrap();
    assert_eq!(on.mutants.limit(), Duration::from_secs(180));

    for (tail, why) in [
        ("mutants: {}", "tools가 있어야"),
        ("mutants:", "tools가 있어야"),
        ("mutants: {minutes: 3}", "tools가 있어야"),
        ("mutants: {tools: [stryker]}", "\"stryker\"를 모릅니다"),
        ("mutants: {tools: [gremlins], minutes: -1}", "사이여야"),
        ("mutants: {tools: [gremlins], minutes: 241}", "사이여야"),
        ("mutants: {tools: [gremlins], timeout: 3}", "timeout"),
        ("mutants: true", "cannot unmarshal"),
    ] {
        let e = parse(tail).expect_err(tail).to_string();
        assert!(e.contains(why), "{tail}: {e}");
    }
}

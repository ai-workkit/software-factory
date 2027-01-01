//! 계획 파일의 검사. `examples/plan/`의 계획을 빌드한 `factory`와 JSON Schema에 함께 넣어 본다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use factory::judge::paths::{outside, overlap, Rules};
use factory::judge::taskplan::check;
use gocompat::yaml::{self, Doc, Kind, Node};
use regex::Regex;
use serde_json::{json, Value};

/// 거절하는 예제와 그 까닭. 예제 하나는 한 가지만 틀리다. 셋째는 JSON Schema도 거절하는지다.
const REJECTED: [(&str, &str, bool); 10] = [
    (
        "unknown-key",
        "line 13: field depends_on not found in type plan.task",
        true,
    ),
    (
        "duplicate-id",
        "일감 id가 겹칩니다: \"login\" (1번째와 2번째)",
        false,
    ),
    (
        "missing-dependency",
        "일감 \"login-api\"의 blocked_by에 이 계획에 없는 일감 id가 있습니다: \"password-hash\"",
        false,
    ),
    (
        "cycle",
        "blocked_by가 순환합니다: \"login-api\", \"session\"",
        false,
    ),
    (
        "overlapping-scope",
        "서로 기다리지 않는 두 일감의 고쳐도 되는 경로가 겹칩니다: \"login-api\"의 \"internal/login/\", \"login-limit\"의 \"internal/*/limit.go\"",
        false,
    ),
    (
        "no-acceptance-criteria",
        "일감 \"login-api\"에 acceptance_criteria가 없습니다",
        true,
    ),
    (
        "uncovered-requirement",
        "맡은 일감이 없는 요구사항입니다: \"R2\"",
        false,
    ),
    (
        "contract-in-scope",
        "일감 \"login-api\"의 고쳐도 되는 경로에 계약 파일이 들어 있습니다: \"api/login.yaml\"",
        false,
    ),
    (
        "bad-contract-hash",
        "계약 파일의 sha256은 소문자 16진수 64자여야 합니다: \"api/login.yaml\"",
        true,
    ),
    (
        "unknown-agent",
        "일감 \"login-api\"의 agent가 프로젝트 설정의 agents에 없습니다: \"careful\"",
        false,
    ),
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example(name: &str) -> String {
    let path = repo().join("examples/plan").join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn factory(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_factory"));
    command.current_dir(repo()).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// YAML 노드를 JSON 값으로 옮긴다. 예제가 쓰는 모양만 안다.
fn json_of(n: &Node) -> Value {
    match &n.kind {
        Kind::Scalar { value, string, .. } => match value.parse::<i64>() {
            Ok(number) if !string => number.into(),
            _ => value.as_str().into(),
        },
        Kind::Seq(items) => items.iter().map(json_of).collect(),
        Kind::Map(pairs) => {
            let pair = |(k, v): &(Node, Node)| (json_of(k).as_str().unwrap().into(), json_of(v));
            Value::Object(pairs.iter().map(pair).collect())
        }
        Kind::Alias(_) => panic!("예제에 별칭이 있음"),
    }
}

fn value(text: &str) -> Value {
    match yaml::parse(text).unwrap() {
        Doc::Root(root) => json_of(&root),
        Doc::Empty => panic!("빈 문서"),
    }
}

fn schema() -> Value {
    let path = repo().join("docs/schema/plan.schema.json");
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// 값이 스키마에 맞는지다. 우리 스키마가 쓰는 낱말만 알고, 모르는 낱말이 있으면 헛돌지 않게 실패한다.
fn fits(root: &Value, rule: &Value, v: &Value) -> bool {
    rule.as_object().unwrap().iter().all(|(word, want)| {
        let size = || usize::try_from(want.as_u64().unwrap()).unwrap();
        let chars = || v.as_str().map(|s| s.chars().count());
        match word.as_str() {
            "$schema" | "title" | "description" | "$defs" => true,
            "$ref" => {
                let at = want.as_str().unwrap().strip_prefix('#').unwrap();
                fits(root, root.pointer(at).unwrap(), v)
            }
            "const" => v == want,
            "type" => match want.as_str().unwrap() {
                "object" => v.is_object(),
                "array" => v.is_array(),
                "string" => v.is_string(),
                other => panic!("모르는 type {other}"),
            },
            "required" => {
                let mut names = want.as_array().unwrap().iter();
                names.all(|name| v.get(name.as_str().unwrap()).is_some())
            }
            "properties" => v.as_object().is_none_or(|v| {
                let mut rules = want.as_object().unwrap().iter();
                rules.all(|(name, rule)| v.get(name).is_none_or(|v| fits(root, rule, v)))
            }),
            "additionalProperties" => {
                assert_eq!(want, &json!(false));
                let known = rule["properties"].as_object().unwrap();
                let mut given = v.as_object().into_iter().flat_map(|v| v.keys());
                given.all(|name| known.contains_key(name))
            }
            "items" => v
                .as_array()
                .is_none_or(|v| v.iter().all(|v| fits(root, want, v))),
            "minItems" => v.as_array().is_none_or(|v| v.len() >= size()),
            "minLength" => chars().is_none_or(|n| n >= size()),
            "maxLength" => chars().is_none_or(|n| n <= size()),
            "pattern" => {
                let pattern = Regex::new(want.as_str().unwrap()).unwrap();
                v.as_str().is_none_or(|v| pattern.is_match(v))
            }
            other => panic!("모르는 낱말 {other}"),
        }
    })
}

fn valid(v: &Value) -> bool {
    let schema = schema();
    fits(&schema, &schema, v)
}

/// 설정의 `agents`에 이름이 하나 있다.
fn agents() -> Result<BTreeSet<String>, String> {
    Ok(["fast".to_string()].into())
}

/// JSON은 YAML이기도 하다.
fn problems(plan: &Value) -> Vec<String> {
    check(&plan.to_string(), agents).err().unwrap_or_default()
}

/// 로그인 예제의 일감 하나가 에이전트를 고른 것이다. 스키마의 모든 키가 들어 있다.
fn login() -> Value {
    let mut plan = value(&example("login.yaml"));
    plan["tasks"][1]["agent"] = json!("fast");
    plan
}

/// 프로젝트 설정 파일이다. 끝나면 지운다.
struct Config(PathBuf);

impl Config {
    fn new(name: &str, text: &str) -> Config {
        let name = format!("factory-plan-check-{}-{name}.yaml", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::write(&path, text).unwrap();
        Config(path)
    }

    fn check(&self, plan: &str) -> Output {
        factory(&["-c", self.0.to_str().unwrap(), "plan", "check", plan])
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
    }
}

#[test]
fn the_login_plan_passes() {
    let said = factory(&["plan", "check", "examples/plan/login.yaml"]);
    assert_eq!(text(&said.stderr), "");
    assert_eq!(
        text(&said.stdout),
        "통과\texamples/plan/login.yaml\t일감 4개, 요구사항 3개\n"
    );
    assert_eq!(said.status.code(), Some(0));
    assert!(valid(&login()));
}

#[test]
fn every_rejection_has_an_example_that_fails_for_that_reason_only() {
    let config = Config::new("reject", "agents: {fast: [claude, -p]}\n");
    for (name, why, by_schema) in REJECTED {
        let path = format!("examples/plan/reject/{name}.yaml");
        let said = config.check(&path);
        assert_eq!(text(&said.stdout), format!("{why}\n"), "{name}");
        assert_eq!(
            text(&said.stderr),
            format!("오류: {path}: 문제 1개\n"),
            "{name}"
        );
        assert_eq!(said.status.code(), Some(1), "{name}");
        let plan = value(&example(&format!("reject/{name}.yaml")));
        assert_eq!(valid(&plan), !by_schema, "{name}");
    }
    let mut files: Vec<String> = fs::read_dir(repo().join("examples/plan/reject"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let mut known = REJECTED.map(|(name, ..)| format!("{name}.yaml"));
    known.sort();
    assert_eq!(files, known);
}

/// 이름은 `-c`의 설정에서 찾는다. 설정을 읽지 못하거나 그 설정으로 실행할 수 없으면 이름을 본 척하지 않는다.
#[test]
fn an_agent_name_is_looked_up_in_the_project_config() {
    let plan = "examples/plan/reject/unknown-agent.yaml";
    for (agents, why) in [
        ("{careful: [claude, -p]}", None),
        ("{}", Some("agents에 없습니다: \"careful\"")),
        (
            "{careful: []}",
            Some("agents.careful의 명령이 비어 있습니다"),
        ),
        (
            "{careful: ['', -p]}",
            Some("agents.careful의 명령이 비어 있습니다"),
        ),
        ("{careful: [claude], 'a b': [claude]}", Some("\"a b\"")),
        ("[careful]", Some("cannot unmarshal")),
    ] {
        let config = Config::new("names", &format!("agents: {agents}\n"));
        let said = config.check(plan);
        let (out, code) = (text(&said.stdout), said.status.code());
        match why {
            None => assert_eq!((code, out.starts_with("통과\t")), (Some(0), true), "{out}"),
            Some(why) => {
                assert_eq!(code, Some(1), "{agents}: {out}");
                assert!(out.contains(why), "{agents}: {out}");
            }
        }
    }
    let said = factory(&["-c", "없음.yaml", "plan", "check", plan]);
    assert_eq!(said.status.code(), Some(1));
    assert!(text(&said.stdout).contains("없음.yaml"));
    // 이름을 적지 않은 계획은 설정이 없어도 된다
    let said = factory(&[
        "-c",
        "없음.yaml",
        "plan",
        "check",
        "examples/plan/login.yaml",
    ]);
    assert_eq!(said.status.code(), Some(0));
}

/// 하나를 고치고 다시 돌려야 다음 문제가 보이면 안 된다.
#[test]
fn every_problem_is_shown_at_once() {
    let plan = r###"
id: 로그인
requirements:
  - {id: R1, text: " "}
  - {id: R1, text: 잠긴다}
contracts:
  - path: api/
  - path: db/schema.sql
owner: me
tasks:
  - id: a b
    title: 이름이 틀린 일감
    acceptance_criteria: [응답 형식은 TBD]
    allowed_paths: [/etc/, "web/a b"]
    requirements: [R9]
  - title: ""
    blocked_by: [없음]
    acceptance_criteria: ["둘\n줄"]
  - id: c
    title: 범위를 본문에도 적은 일감
    body: "## 범위\n\n- 고쳐도 되는 경로: `**`\n"
    blocked_by: [c]
    acceptance_criteria: [된다]
    allowed_paths: [db/, "x`, `y"]
    agent: 빠른
  - id: d
    title: 없는 에이전트를 고른 일감
    acceptance_criteria: [된다]
    blocked_by: [c]
    allowed_paths: [d/]
    agent: slow
"###;
    let want = [
        "line 9: field owner not found in type plan",
        "version: 1이 없습니다",
        "계획의 id는 영어, 숫자, -, _로 60자까지이고 첫 글자는 영어나 숫자여야 합니다: \"로그인\"",
        "1번째 요구사항의 text가 비어 있지 않은 한 줄이어야 합니다",
        "요구사항 id가 겹칩니다: \"R1\" (1번째와 2번째)",
        "계약 파일은 저장소 안 파일 하나의 상대 경로여야 합니다 (glob 글자, . .. 단계 없이): \"api/\"",
        "1번째 일감의 id는 영어, 숫자, -, _로 60자까지이고 첫 글자는 영어나 숫자여야 합니다: \"a b\"",
        "2번째 일감에 id가 없습니다",
        "1번째 일감의 완료 조건에 미정 표시가 남아 있습니다: \"응답 형식은 TBD\"",
        "1번째 일감의 고쳐도 되는 경로를 읽을 수 없습니다: \"/etc/\" (빈 단계나 . .. 단계가 있습니다 (맨 앞의 / 포함))",
        "1번째 일감의 고쳐도 되는 경로를 읽을 수 없습니다: \"web/a b\" (공백이 있음)",
        "1번째 일감의 requirements에 이 계획에 없는 요구사항 id가 있습니다: \"R9\"",
        "2번째 일감의 title이 비어 있지 않은 한 줄이어야 합니다",
        "2번째 일감에 allowed_paths가 없습니다",
        "2번째 일감의 완료 조건이 비어 있지 않은 한 줄이어야 합니다: \"둘\\n줄\"",
        "2번째 일감의 blocked_by에 이 계획에 없는 일감 id가 있습니다: \"없음\"",
        "일감 \"c\"의 body에 완료 조건이나 고쳐도 되는 경로가 있습니다 (acceptance_criteria와 allowed_paths에만 적습니다)",
        "일감 \"c\"의 고쳐도 되는 경로를 읽을 수 없습니다: \"x`, `y\" (백틱이 있음)",
        "일감 \"c\"의 고쳐도 되는 경로에 계약 파일이 들어 있습니다: \"db/schema.sql\"",
        "일감 \"c\"의 agent는 영어, 숫자, -, _로 60자까지이고 첫 글자는 영어나 숫자여야 합니다: \"빠른\"",
        "일감 \"d\"의 agent가 프로젝트 설정의 agents에 없습니다: \"slow\"",
        "맡은 일감이 없는 요구사항입니다: \"R1\"",
        "blocked_by가 순환합니다: \"c\"",
    ];
    assert_eq!(check(plan, agents).unwrap_err(), want);
}

#[test]
fn a_file_that_is_not_this_version_stops_at_that() {
    for (plan, why) in [
        ("", "파일이 비어 있습니다"),
        (
            "version: 2\ntasks: 새 모양\n",
            "version 2를 모릅니다 (이 factory는 1만 읽습니다)",
        ),
    ] {
        assert_eq!(check(plan, agents).unwrap_err(), [why]);
    }
    assert_eq!(check("version: [1", agents).unwrap_err().len(), 1);
    let said = factory(&["plan", "check", "없음.yaml"]);
    assert_eq!(said.status.code(), Some(1));
    assert!(text(&said.stderr).contains("없음.yaml"));
    for args in [&["plan"][..], &["plan", "ready", "a"], &["plan", "check"]] {
        let said = factory(args);
        let why = "오류: 쓰는 법: factory plan check|apply|status <계획 파일>\n";
        assert_eq!(
            (text(&said.stderr), said.status.code()),
            (why, Some(1)),
            "{args:?}"
        );
    }
}

/// 기다리는 사이면 차례로 돌아 겹쳐도 된다. 한 다리 건너 기다려도 같다.
#[test]
fn tasks_that_wait_for_each_other_may_share_paths() {
    let plan = |last: &str| {
        let task = |id: &str, wait: &[&str], path: &str| {
            json!({"id": id, "title": id, "blocked_by": wait, "requirements": ["R1"],
                   "acceptance_criteria": ["된다"], "allowed_paths": [path]})
        };
        json!({"version": 1, "requirements": [{"id": "R1", "text": "된다"}], "tasks": [
            task("last", &[last], "app/a.go"),
            task("middle", &["first"], "web/"),
            task("first", &[], "app/"),
            task("other", &[], "docs/"),
        ]})
    };
    assert_eq!(problems(&plan("middle")), Vec::<String>::new());
    assert_eq!(problems(&plan("other")).len(), 1);
}

/// 스키마와 명령이 같은 키를 받고 같은 키를 요구한다.
#[test]
fn the_schema_and_the_command_agree_on_keys() {
    let schema = schema();
    for (at, rule) in [
        ("", "".to_string()),
        (
            "/requirements/0",
            "/properties/requirements/items".to_string(),
        ),
        ("/contracts/0", "/properties/contracts/items".to_string()),
        ("/tasks/1", "/properties/tasks/items".to_string()),
    ] {
        let rule = schema.pointer(&rule).unwrap();
        let change = |f: &dyn Fn(&mut serde_json::Map<String, Value>)| {
            let mut plan = login();
            f(plan.pointer_mut(at).unwrap().as_object_mut().unwrap());
            plan
        };
        let extra = change(&|m| {
            m.insert("extra".into(), "x".into());
        });
        let found = problems(&extra);
        assert!(!valid(&extra), "{at}");
        assert!(
            found.len() == 1 && found[0].contains("field extra not found"),
            "{at}: {found:?}"
        );
        let required = rule["required"].as_array().unwrap();
        for name in rule["properties"].as_object().unwrap().keys() {
            let given = login().pointer(at).unwrap().get(name).is_some();
            assert!(given, "예제의 {at}에 {name}이 없어 견주지 못함");
            let without = change(&|m| {
                m.remove(name);
            });
            let needed = required.iter().any(|r| r == name);
            assert_eq!(valid(&without), !needed, "{at}/{name}");
            // 계약을 지우는 것처럼 없어도 되는 키는 명령도 받는다
            assert_eq!(problems(&without).is_empty(), !needed, "{at}/{name}");
        }
    }
}

/// 스키마의 값 규칙도 명령과 같은 답을 낸다.
#[test]
fn the_schema_and_the_command_agree_on_values() {
    let long = "a".repeat(61);
    let path = format!("{}/", "a".repeat(256));
    for (at, bad) in [
        ("/version", json!(2)),
        ("/id", json!("")),
        ("/id", json!("a/b")),
        ("/requirements", json!([])),
        ("/tasks", json!([])),
        ("/requirements/0/text", json!("  ")),
        ("/contracts/0/path", json!("")),
        ("/contracts/0/sha256", json!("")),
        ("/contracts/0/sha256", json!("F".repeat(64))),
        ("/tasks/3/id", json!(long)),
        ("/tasks/3/id", json!("-a")),
        ("/tasks/3/title", json!("두\n줄")),
        ("/tasks/3/acceptance_criteria", json!([])),
        ("/tasks/3/acceptance_criteria", json!([""])),
        ("/tasks/3/allowed_paths", json!([])),
        ("/tasks/1/agent", json!("")),
        ("/tasks/1/agent", json!("claude -p")),
        ("/tasks/3/allowed_paths", json!([""])),
        ("/tasks/3/allowed_paths", json!([path])),
    ] {
        let mut plan = login();
        *plan.pointer_mut(at).unwrap() = bad.clone();
        assert!(!valid(&plan), "스키마가 받음: {at} {bad}");
        assert!(!problems(&plan).is_empty(), "명령이 받음: {at} {bad}");
    }
}

/// 두 규칙이 모두 허용하는 경로가 하나라도 있으면 늘 겹친다고 답한다. 실제 범위 검사(`outside`)와 견준다.
#[test]
fn an_overlap_is_never_missed() {
    let names = ["a", "ab", "b.go", "a_test.go"];
    let mut files: Vec<String> = names.map(str::to_string).to_vec();
    for _ in 0..2 {
        let deeper = files
            .iter()
            .flat_map(|f| names.iter().map(move |n| format!("{f}/{n}")));
        files = files.iter().cloned().chain(deeper).collect();
    }
    let rules = [
        "a",
        "a/",
        "ab/",
        "/**",
        "**",
        "**/",
        "*",
        "*/",
        "a/*",
        "a/**",
        "a/**/b.go",
        "**/a/",
        "*.go",
        "*_test.go",
        "a/*.go",
        "a/*_test.go",
        "a*",
        "a?",
        "[ab]/",
        "[^a]*",
        "a\\b/",
        "*/a/*",
        "a/b.go",
        "a/ab/",
        "**/a/**/a",
        "b.go",
    ];
    for a in rules {
        for b in rules {
            let Ok(said) = overlap(a, b) else {
                assert!([a, b].contains(&"/**"), "{a} {b}");
                continue;
            };
            let shared = files.iter().find(|f| {
                let one = std::slice::from_ref(*f);
                [a, b]
                    .iter()
                    .all(|r| outside(&Rules::new([r]), one).is_empty())
            });
            assert!(said || shared.is_none(), "{a}와 {b}가 {shared:?}에서 겹침");
            assert_eq!(overlap(b, a), Ok(said), "{a} {b}");
        }
    }
    // 갈리는 것이 확실하면 막지 않는다
    for (a, b) in [
        ("internal/login/", "internal/password/"),
        ("internal/*", "internal/login/a.go"),
        ("docs/*.md", "docs/*.png"),
        ("a*/x", "b*/x"),
        ("internal/login.go", "internal/login/"),
    ] {
        assert_eq!(overlap(a, b), Ok(false), "{a} {b}");
    }
    // glob 둘이 만나는지 글자만 보고 알 수 없으면 겹친다고 본다
    for (a, b) in [("[ab]x/", "[cd]x/"), ("*a*", "*b*")] {
        assert_eq!(overlap(a, b), Ok(true), "{a} {b}");
    }
    // 단계가 많아도 금방 끝난다
    let many = "**/a/".repeat(50);
    assert_eq!(overlap(&many, &format!("{many}b")), Ok(true));
}

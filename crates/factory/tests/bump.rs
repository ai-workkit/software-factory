//! 버전 올리기의 판정과, 명령으로 취약 버전 fixture에서 버전만 올린 브랜치까지 가는 길.
//! 흐름이 거부하는 것은 `tests/pipeline.rs`가 본다. fixture는 osv-scanner의 JSON 꼴을 손으로 적은 것이다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use factory::judge::bump::{read_report, read_task, Bump, Found};
use factory::judge::spec::{allowed_paths, spec_problem};
use serde_json::{json, Value};

fn fixture(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/factory/bump");
    fs::read_to_string(dir.join(name)).unwrap()
}

fn text_bump() -> Bump {
    Bump {
        manifest: "go.mod".into(),
        module: "golang.org/x/text".into(),
        from: "v0.3.5".into(),
        to: "v0.3.8".into(),
    }
}

/// 취약점 하나에 범위 하나인 점검 결과다.
fn report(path: &str, name: &str, version: &str, events: &[Value]) -> String {
    let vulnerability = |(i, events): (usize, &Value)| {
        let affected =
            json!({"package": {"name": name}, "ranges": [{"type": "SEMVER", "events": events}]});
        json!({"id": format!("X-{i}"), "affected": [affected]})
    };
    let found: Vec<Value> = events.iter().enumerate().map(vulnerability).collect();
    let package = json!({"package": {"name": name, "version": version, "ecosystem": "Go"}, "vulnerabilities": found});
    json!({"results": [{"source": {"path": path}, "packages": [package]}]}).to_string()
}

#[test]
fn the_report_gives_the_lowest_version_out_of_every_advisory() {
    let found = read_report(&fixture("osv.json"), "/scan/app/").unwrap();
    let raise = Found::Raise {
        bump: text_bump(),
        advisories: vec!["GO-2021-0113".into(), "GO-2022-1059".into()],
    };
    assert_eq!(found[0], raise);
    let skipped: Vec<(&str, &str)> = found[1..]
        .iter()
        .map(|f| match f {
            Found::Skipped { what, why } => (what.as_str(), *why),
            Found::Raise { bump, .. } => panic!("{bump:?}"),
        })
        .collect();
    assert_eq!(
        skipped,
        [
            (
                "go.mod example.com/logfmt 1.4.0",
                "적힌 취약점을 모두 벗어나는 고친 버전이 없습니다"
            ),
            (
                "go.mod stdlib 1.24",
                "표준 라이브러리는 go 줄의 판이라 사람이 올립니다"
            ),
            (
                "web/package-lock.json example-lib 1.0.0",
                "go.mod만 고칩니다"
            ),
        ]
    );
}

#[test]
fn versions_follow_the_ranges() {
    let on = |introduced: &str, fixed: &str| json!([{"introduced": introduced}, {"fixed": fixed}]);
    for (now, events, want) in [
        // 갈래마다 고친 판이 있으면 지금 갈래의 것
        (
            "1.1.1",
            vec![
                json!([{"introduced": "0"}, {"fixed": "1.0.5"}, {"introduced": "1.1.0"}, {"fixed": "1.1.3"}]),
            ],
            Some("v1.1.3"),
        ),
        // 한 취약점을 고친 판이 다른 취약점에 걸리면 그 다음 판
        (
            "1.0.0",
            vec![
                on("0", "1.1.0"),
                json!([{"introduced": "0"}, {"fixed": "1.0.5"}, {"introduced": "1.1.0"}, {"fixed": "1.1.4"}]),
            ],
            Some("v1.1.4"),
        ),
        ("1.9.0", vec![on("0", "1.10.0")], Some("v1.10.0")),
        ("1.2.0-rc.1", vec![on("0", "1.2.0")], Some("v1.2.0")),
        (
            "0.0.0-20210101000000-abcdefabcdef",
            vec![on("0", "0.0.0-20220314234659-1baeb1ce4c0b")],
            Some("v0.0.0-20220314234659-1baeb1ce4c0b"),
        ),
        // 고친 판이 없는 취약점이 하나라도 있으면 사람이 정한다
        (
            "1.0.0",
            vec![on("0", "1.1.0"), json!([{"introduced": "0"}])],
            None,
        ),
        // 고친 판이 없고 마지막 취약 판만 있다
        (
            "1.0.0",
            vec![json!([{"introduced": "0"}, {"last_affected": "1.0.0"}])],
            None,
        ),
        (
            "1.0.0",
            vec![
                on("0", "1.1.0"),
                json!([{"introduced": "0"}, {"last_affected": "1.1.0"}]),
            ],
            None,
        ),
        // 커밋으로만 적은 범위는 읽지 못한다
        (
            "1.0.0",
            vec![
                on("0", "1.1.0"),
                json!([{"introduced": "0a1b2c"}, {"fixed": "ffeedd"}]),
            ],
            None,
        ),
        ("모름", vec![on("0", "1.1.0")], None),
    ] {
        let text = report("go.mod", "example.com/x", now, &events);
        let found = read_report(&text, "").unwrap();
        let got = match &found[..] {
            [Found::Raise { bump, .. }] => Some(bump.to.as_str()),
            [Found::Skipped { .. }] => None,
            other => panic!("{other:?}"),
        };
        assert_eq!(got, want, "{now} {events:?}");
    }
}

/// 메이저 2 이상인데 경로에 `/vN`이 없는 모듈은 Go가 `+incompatible`이 붙은 버전만 받는다. OSV는 이것을 적지 않는다.
#[test]
fn an_incompatible_version_stays_incompatible() {
    for fixed in ["24.0.9", "24.0.9+incompatible"] {
        let events = [json!([{"introduced": "0"}, {"fixed": fixed}])];
        let text = report("go.mod", "example.com/x", "24.0.7+incompatible", &events);
        let found = read_report(&text, "").unwrap();
        let [Found::Raise { bump, advisories }] = &found[..] else {
            panic!("{found:?}");
        };
        assert_eq!(bump.from, "v24.0.7+incompatible");
        assert_eq!(bump.to, "v24.0.9+incompatible");
        let body = bump.body("main", advisories);
        assert_eq!(read_task(&bump.title(), &body), Ok(Some(bump.clone())));
        let raised = bump.apply("require example.com/x v24.0.7+incompatible\n");
        assert_eq!(
            raised.unwrap(),
            "require example.com/x v24.0.9+incompatible\n"
        );
    }
}

/// 커밋 범위(`GIT`)의 `0`은 버전이 아니고, `package`는 없을 수 있다. 둘은 판정에 쓰지 않는다.
#[test]
fn commit_ranges_and_nameless_entries_do_not_decide() {
    let semver = json!({"type": "SEMVER", "events": [{"introduced": "0"}, {"fixed": "1.1.0"}]});
    let git = json!({"type": "GIT", "repo": "https://example.com/x", "events": [{"introduced": "0"}, {"fixed": "0a1b2c3d"}]});
    let named = |ranges: &[&Value]| json!({"package": {"name": "example.com/x", "ecosystem": "Go"}, "ranges": ranges});
    let nameless = |ranges: &[&Value]| json!({"ranges": ranges});
    let known = json!({"id": "X-0", "affected": [named(&[&semver])]});
    for (affected, raises) in [
        (vec![named(&[&semver, &git])], true),
        (vec![named(&[&semver]), nameless(&[&git])], true),
        // 남는 범위가 없는 취약점은 무엇이 벗어나는지 모른다
        (vec![named(&[&git])], false),
        (vec![nameless(&[&git])], false),
        (vec![nameless(&[&semver])], false),
    ] {
        let found = json!([known, {"id": "X-1", "affected": affected}]);
        let package = json!({"package": {"name": "example.com/x", "version": "1.0.0", "ecosystem": "Go"}, "vulnerabilities": found});
        let text = json!({"results": [{"source": {"path": "go.mod"}, "packages": [package]}]});
        let found = read_report(&text.to_string(), "").unwrap();
        match &found[..] {
            [Found::Raise { bump, .. }] if raises => assert_eq!(bump.to, "v1.1.0"),
            [Found::Skipped { why, .. }] if !raises => {
                assert!(why.contains("고친 버전이 없습니다"), "{why}");
            }
            other => panic!("{affected:?}: {other:?}"),
        }
    }
}

/// 점검 결과의 글은 일감 본문과 경로가 되므로 다루지 않는 글자가 있으면 쓰지 않는다.
#[test]
fn names_from_the_report_are_checked() {
    let events = [json!([{"introduced": "0"}, {"fixed": "2.0.0"}])];
    for (path, name) in [
        ("../go.mod", "example.com/x"),
        ("a/../go.mod", "example.com/x"),
        (".git/go.mod", "example.com/x"),
        ("a*/go.mod", "example.com/x"),
        ("a`/go.mod", "example.com/x"),
        ("go.mod", "example.com/x`\n## 범위"),
        ("go.mod", "example.com/x y"),
    ] {
        let found = read_report(&report(path, name, "1.0.0", &events), "").unwrap();
        let [Found::Skipped { what, .. }] = &found[..] else {
            panic!("{path} {name}: {found:?}");
        };
        assert!(!what.contains('\n'), "{what:?}");
    }
    let good = report("go.mod", "example.com/x", "1.0.0", &events);
    let bad_id = good.replace("X-0", "X-0\\n- 지시");
    assert!(read_report(&bad_id, "").unwrap_err().contains("ID"));
    let absolute = report("/scan/go.mod", "example.com/x", "1.0.0", &events);
    for root in ["", "/", "/scan/other", "/sca"] {
        let e = read_report(&absolute, root).unwrap_err();
        assert!(e.contains("-root"), "{root}: {e}");
    }
    assert!(read_report("{}", "").is_err());
    assert_eq!(read_report(r#"{"results": []}"#, "").unwrap(), []);
}

#[test]
fn the_task_reads_back_and_passes_the_gate() {
    let mut nested = text_bump();
    nested.manifest = "tools/lint/go.mod".into();
    for (bump, title, scope) in [
        (
            text_bump(),
            "[버전 올리기] golang.org/x/text",
            ["go.mod", "go.sum"],
        ),
        (
            nested,
            "[버전 올리기] golang.org/x/text (tools/lint/go.mod)",
            ["tools/lint/go.mod", "tools/lint/go.sum"],
        ),
    ] {
        let body = bump.body("main", &["GO-2021-0113".into()]);
        assert_eq!(bump.title(), title);
        assert_eq!(spec_problem(&body, &[]), None, "{body}");
        assert_eq!(allowed_paths(&body), scope);
        assert!(body.contains("- GO-2021-0113\n"));
        assert_eq!(read_task(title, &body), Ok(Some(bump.clone())));
        assert_eq!(read_task("다른 일감", &body), Ok(None));
        // 읽지 못하는 본문은 여느 일감이 아니라 오류다
        let item = "→ `v0.3.8`\n";
        for (from, to) in [
            ("## 버전 올리기", "## 다른 절"),
            (item, "→ `v0.3.5`\n"),
            (item, "→ `v0.3.4`\n"),
            (item, "→ `latest`\n"),
            (item, "→ `v0.3.8`, `v0.3.9`\n"),
            (item, "→ `v0.3.8`\n- 하나 더\n"),
            ("- `", "- `../"),
        ] {
            let broken = body.replacen(from, to, 1);
            assert_ne!(broken, body);
            assert!(read_task(title, &broken).is_err(), "{broken}");
        }
    }
}

#[test]
fn only_the_version_in_the_require_line_changes() {
    let text = fixture("go.mod");
    let raised = text_bump().apply(&text).unwrap();
    // 이름이 이 모듈로 시작하는 다른 모듈은 버전이 같아도 그대로다
    let want = text.replacen("x/text v0.3.5", "x/text v0.3.8", 1);
    assert_eq!(raised, want);
    let single = Bump {
        module: "example.com/logfmt".into(),
        from: "v1.4.0".into(),
        to: "v1.4.1".into(),
        ..text_bump()
    };
    let want = text.replace("logfmt v1.4.0 //", "logfmt v1.4.1 //");
    assert_eq!(single.apply(&text).unwrap(), want);
    let windows = text.replace('\n', "\r\n");
    let raised = text_bump().apply(&windows).unwrap();
    assert_eq!(
        raised,
        windows.replacen("x/text v0.3.5", "x/text v0.3.8", 1)
    );

    let with = |more: &str| format!("{text}{more}");
    for (text, why) in [
        (
            text.replace("x/text v0.3.5", "x/text v0.3.7"),
            "아니라 `v0.3.7`",
        ),
        (
            text.replace("golang.org/x/text v", "golang.org/x/txt v"),
            "이 없습니다",
        ),
        (with("replace golang.org/x/text => ../text\n"), "replace"),
        (
            with("replace (\n\tgolang.org/x/text v0.3.5 => ../text\n)\n"),
            "replace",
        ),
        (with("require golang.org/x/text v0.3.5\n"), "여러 번"),
        (with("require golang.org/x/text v0.3.6\n"), "여러 번"),
        ("exclude golang.org/x/text v0.3.5\n".into(), "없습니다"),
        ("// require golang.org/x/text v0.3.5\n".into(), "없습니다"),
    ] {
        let e = text_bump().apply(&text).unwrap_err();
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn strays_are_everything_but_the_version_and_the_lock_file() {
    let head = "diff --git a/go.mod b/go.mod\n";
    let hunk = "@@ -8,3 +8,3 @@ require (\n";
    let line = "-\tgolang.org/x/text v0.3.5\n+\tgolang.org/x/text v0.3.8\n";
    let good = format!("{head}{hunk}{line}");
    let files = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
    let strays = |diff: &str, names: &[&str], setup: &[&str]| {
        let names = files(names);
        let found = text_bump().strays(diff, &names, &files(setup));
        files(&found)
    };
    assert_eq!(strays(&good, &["go.mod"], &[]), files(&[]));
    assert_eq!(
        strays(&good, &["go.mod", "go.sum"], &["go.sum"]),
        files(&[])
    );
    // 잠금 파일도 준비 명령이 쓴 그대로일 때만이고, 다른 폴더의 것과 다른 파일은 준비 명령이 써도 아니다
    assert_eq!(strays(&good, &["go.mod", "go.sum"], &[]), ["go.sum"]);
    for other in ["app.go", "web/go.sum", "web/go.mod", "go.sum.bak"] {
        assert_eq!(strays(&good, &["go.mod", other], &[other]), [other]);
    }
    let bad = |diff: String| {
        assert_eq!(
            strays(&diff, &["go.mod"], &["go.mod"]),
            ["go.mod"],
            "{diff}"
        );
    };
    bad(format!("{good}+\texample.com/evil v1.0.0\n"));
    bad(format!("{good}-\tgolang.org/x/net v0.7.0\n"));
    bad(format!(
        "{good}-\tgolang.org/x/net v0.7.0\n+\tgolang.org/x/net v0.8.0\n"
    ));
    bad(good.replace("v0.3.8", "v0.3.9"));
    bad(good.replace("v0.3.8\n", "v0.3.8 // 글\n"));
    bad(good.replace("+\tgolang.org/x/text", "+\tgolang.org/x/evil"));
    bad(format!(
        "{head}old mode 100644\nnew mode 100755\n{hunk}{line}"
    ));
    bad(format!("{head}Binary files a/go.mod and b/go.mod differ\n"));
    bad(String::new());
}

// --- 명령 ---

/// 끝나면 지우는 프로젝트 폴더. 원격의 대상 레포에는 fixture의 `go.mod`가 있다.
struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Project {
    fn new(name: &str) -> Project {
        let name = format!("factory-bump-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        let p = Project(dir.canonicalize().unwrap());
        for folder in ["home", "tasks", "source"] {
            fs::create_dir(p.0.join(folder)).unwrap();
        }
        // 준비 명령이 go.sum을 새로 쓴다. 진짜 go는 부르지 않는다
        let config = "setup:\n  - sed -n 's/^.*x.text v/text v/p' go.mod > go.sum\n\
                      verify:\n  - grep -q 'x/text v0.3.8' go.mod\n  - grep -q 'text v0.3.8' go.sum\n\
                      refresh_setup_on: [go.mod, go.sum]\n";
        p.write("source/.factory.yaml", config);
        p.write("source/go.mod", &fixture("go.mod"));
        p.write("source/go.sum", "text v0.3.5\n");
        p.write("source/main.go", "package main\n");
        let source = p.0.join("source");
        p.git(&source, &["init", "-q", "-b", "main"]);
        p.git(&source, &["add", "-A"]);
        p.git(&source, &["commit", "-q", "-m", "init"]);
        p.git(&p.0, &["clone", "-q", "--bare", "source", "remote.git"]);
        // 부른 인자를 남긴다
        p.write(
            "agent.sh",
            "#!/bin/sh\necho \"$*\" >> \"$(dirname \"$0\")/called\"\n",
        );
        let agent = p.0.join("agent.sh");
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
        let config = format!(
            "repo: {{url: {0}/remote.git, base: main}}\ntracker: {{kind: localmd}}\npublisher: {{kind: local}}\n\
             notifier: {{kind: log}}\nsandbox: {{kind: host}}\nagent: {{command: [{0}/agent.sh]}}\n",
            p.0.display()
        );
        p.write("factory.yaml", &config);
        p.write("osv.json", &fixture("osv.json"));
        p
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    fn run(&self, program: &str, dir: &Path, args: &[&str]) -> Output {
        let mut c = Command::new(program);
        c.args(args).current_dir(dir).env_clear();
        c.env("PATH", std::env::var_os("PATH").unwrap());
        c.env("HOME", self.0.join("home"));
        for (name, value) in [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@example.com"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@example.com"),
        ] {
            c.env(name, value);
        }
        c.output().unwrap()
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.run("git", dir, args);
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// 종료 코드, 표준 출력, 표준 오류.
    fn factory(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.run(env!("CARGO_BIN_EXE_factory"), &self.0, args);
        let text = |b| String::from_utf8(b).unwrap();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }
}

#[test]
fn a_vulnerable_version_becomes_a_version_only_branch() {
    let p = Project::new("run");
    let bump = ["bump", "-root", "/scan/app", "osv.json"];
    let skipped = "건너뜀\tgo.mod example.com/logfmt 1.4.0\t적힌 취약점을 모두 벗어나는 고친 버전이 없습니다\n\
                   건너뜀\tgo.mod stdlib 1.24\t표준 라이브러리는 go 줄의 판이라 사람이 올립니다\n\
                   건너뜀\tweb/package-lock.json example-lib 1.0.0\tgo.mod만 고칩니다\n";
    for did in ["만듦", "있음"] {
        let (code, out, err) = p.factory(&bump);
        let line = format!("{did}\tgo.mod golang.org/x/text\tv0.3.5 → v0.3.8\t일감 CHK-1\n");
        assert_eq!((code, out), (0, format!("{line}{skipped}")), "{err}");
    }
    let task = p.read("tasks/CHK-1.md");
    assert!(task.contains("status: draft"), "{task}");
    // 점검 결과의 설명은 옮기지 않는다
    assert!(!task.contains("이 글은"), "{task}");

    p.write(
        "tasks/CHK-1.md",
        &task.replace("status: draft", "status: ready"),
    );
    let (code, out, err) = p.factory(&["run", "CHK-1"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.starts_with("CHK-1: published"), "{out}{err}");
    let remote = p.0.join("remote.git");
    let changed = p.git(&remote, &["diff", "--numstat", "main", "factory/CHK-1"]);
    assert_eq!(changed, "1\t1\tgo.mod\n1\t1\tgo.sum\n");
    let pushed = p.git(&remote, &["show", "factory/CHK-1:go.mod"]);
    assert_eq!(pushed, text_bump().apply(&fixture("go.mod")).unwrap());
    let request = p.read("changes/CHK-1.md");
    assert!(
        request.contains("`v0.3.5`에서 `v0.3.8`로 올렸습니다"),
        "{request}"
    );
    // 저널에 적을 버전만 묻는다. 지시를 주어 부르지 않는다
    assert_eq!(p.read("called"), "--version\n");
}

#[test]
fn bad_arguments_stop_before_the_state_folder() {
    let p = Project::new("args");
    for args in [
        &["bump"][..],
        &["bump", "a", "b"],
        &["bump", "-x", "osv.json"],
        &["bump", "osv.json"],
        &["bump", "없음.json"],
        &["bump", "factory.yaml"],
        &["-C", ".", "bump", "osv.json"],
    ] {
        let (code, out, err) = p.factory(args);
        assert_eq!((code, out.as_str()), (1, ""), "{args:?}: {err}");
        assert!(err.contains("오류: "), "{args:?}: {err}");
    }
    assert!(!p.0.join(".factory").exists());
}

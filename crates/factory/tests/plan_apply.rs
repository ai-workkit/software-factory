//! 계획의 일감을 만들고 지금을 보는 길. 빌드한 `factory`를 로컬 일감 창구로 돌린다. GitHub 창구는 `tests/http.rs`가 가짜 서버로 본다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use factory::core::{Status, Task};
use factory::io::host::{self, now};
use factory::io::localmd;
use factory::io::state::PlanNotes;
use factory::judge::outgoing::{Masked, Masker, Secrets};
use factory::judge::planned::{body, standings, tally, LastRun, Stage};
use factory::judge::taskplan::{check, Contents, Plan};
use factory::pipeline::{apply, PlanDeps};
use factory::roles::{Cancel, Created, PlanDraft, PlanTracker, RoleError, Tracker};
use jiff::SignedDuration;
use journal::Reader;
use rusqlite::Connection;

const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
];
const SECRET: &str = "planted-token-value";

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-plan-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir.canonicalize().unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn login() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plan/login.yaml");
    fs::read_to_string(path).unwrap()
}

/// 에이전트를 고르지 않은 계획을 읽는다.
fn read(text: &str) -> Plan {
    check(text, || Ok(BTreeSet::new())).unwrap()
}

/// 비밀값과 사용자의 git 설정을 물려받지 않는 명령이다. 종료 코드, 표준 출력, 표준 오류를 준다.
fn run(dir: &Path, program: &str, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir).env_clear();
    command.env("PATH", std::env::var_os("PATH").unwrap());
    command.env("HOME", dir).env("GITHUB_TOKEN", SECRET);
    let out = command.envs(GIT_ENV.iter().copied()).output().unwrap();
    let text = |raw| String::from_utf8(raw).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// 로컬 일감 창구를 쓰는 프로젝트다. 대상 레포의 base에는 로그인 계획의 계약 파일이 있다.
struct Project(Dir);

impl Project {
    fn new() -> Project {
        let p = Project(Dir::new());
        write(&p.at("source/.factory.yaml"), "verify:\n  - 'true'\n");
        write(&p.at("source/api/login.yaml"), "openapi: 3.1.0\n");
        write(&p.at("source/db/schema.sql"), "-- users\n");
        p.git(&["init", "--quiet", "-b", "main"]);
        p.commit();
        p.config("tracker: {kind: localmd}");
        fs::create_dir(p.at("tasks")).unwrap();
        write(&p.at("plan.yaml"), &login());
        p
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0 .0.join(path)
    }

    fn config(&self, tracker: &str) {
        let source = self.at("source");
        write(
            &self.at("factory.yaml"),
            &format!(
                "repo: {{url: {}, base: main}}\n{tracker}\npublisher: {{kind: local}}\n\
                 notifier: {{kind: log}}\nsandbox: {{kind: host}}\nagent: {{command: ['false']}}\n",
                source.display()
            ),
        );
    }

    fn git(&self, args: &[&str]) {
        let said = run(&self.at("source"), "git", args);
        assert_eq!(said.0, 0, "{args:?}: {said:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", "x"]);
    }

    fn factory(&self, args: &[&str]) -> (i32, String, String) {
        run(&self.0 .0, env!("CARGO_BIN_EXE_factory"), args)
    }

    fn apply(&self) -> (i32, String, String) {
        self.factory(&["plan", "apply", "plan.yaml"])
    }

    /// 일감 파일의 이름과 내용이다.
    fn tasks(&self) -> BTreeMap<String, String> {
        let files = fs::read_dir(self.at("tasks")).unwrap().map(|e| e.unwrap());
        files
            .map(|f| {
                let name = f.file_name().into_string().unwrap();
                (name, fs::read_to_string(f.path()).unwrap())
            })
            .collect()
    }

    /// 거절하고 아무 일감도 만들지 않았는지 본다. 화면의 글을 준다.
    fn refused(&self) -> String {
        let before = self.tasks();
        let (code, out, err) = self.apply();
        assert_eq!(code, 1, "{out}{err}");
        assert_eq!(self.tasks(), before, "{out}{err}");
        out + &err
    }

    fn edit(&self, path: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.at(path)).unwrap();
        assert!(text.contains(from), "{path}에 {from:?}가 없음");
        write(&self.at(path), &text.replace(from, to));
    }
}

#[test]
fn the_login_plan_becomes_draft_tasks_once() {
    let p = Project::new();
    let made = "만듦\tpassword-hash\t일감 CHK-1\n만듦\tlogin-api\t일감 CHK-2\n\
                만듦\tlogin-page\t일감 CHK-3\n만듦\tlogin-e2e\t일감 CHK-4\n";
    assert_eq!(p.apply(), (0, made.into(), String::new()));
    let tasks = p.tasks();
    assert_eq!(
        tasks["CHK-4.md"],
        "---\ntitle: 화면에서 API까지 이어지는 테스트\nstatus: draft\nblocked_by:\n    - CHK-2\n    - CHK-3\n---\n\
         ## 완료 조건\n\n- 로그인에 성공하는 길과 실패하는 길의 테스트가 하나씩 통과한다\n\n\
         ## 범위\n\n- 고쳐도 되는 경로: `e2e/login_*.ts`\n\n## 계획\n\n- 계획 `login`의 일감 `login-e2e`\n\
         - 계약 `api/login.yaml`의 SHA-256 `f39db8e8ede3dc2457c613e2a304e6d478f6e5ec660e4746464f41e76ac77006`\n\
         - 계약 `db/schema.sql`의 SHA-256 `afc07ac2749a06495b5d29a95c01e2ef3e510949053633da3f0df96cd93ec630`\n"
    );
    assert!(tasks["CHK-2.md"].contains("---\n`POST /login`을 `api/login.yaml`대로 만든다."));
    for (name, text) in &tasks {
        assert!(text.contains("\nstatus: draft\n"), "{name}: {text}");
    }
    assert_eq!(tasks.len(), 4);
    assert_eq!(p.factory(&["list"]), (0, String::new(), String::new()));
    // base를 받아 본 폴더를 남기지 않는다
    assert_eq!(fs::read_dir(p.at(".factory/work")).unwrap().count(), 0);

    // 끝난 일감도, 제목을 고친 일감도 다시 만들지 않는다
    p.edit("tasks/CHK-1.md", "status: draft", "status: done");
    p.edit(
        "tasks/CHK-3.md",
        "title: 로그인 화면",
        "title: 로그인 화면 1차",
    );
    p.edit("tasks/CHK-2.md", "`internal/login/`", "`internal/`");
    p.edit("tasks/CHK-4.md", "SHA-256 `afc0", "SHA-256 `0000");
    let (code, out, err) = p.apply();
    let there = "있음\tpassword-hash\t일감 CHK-1\n있음\tlogin-api\t일감 CHK-2\t계획과 다름: allowed_paths\n\
                 있음\tlogin-page\t일감 CHK-3\t계획과 다름: title\n있음\tlogin-e2e\t일감 CHK-4\t계획과 다름: contracts\n";
    assert_eq!((code, out.as_str(), err.as_str()), (0, there, ""));
    assert_eq!(p.tasks().len(), 4);

    // 계획에 더한 일감만 만든다
    p.edit(
        "plan.yaml",
        "\ntasks:\n",
        "\ntasks:\n  - id: limit\n    title: 시도 제한\n    blocked_by: [login-api]\n    acceptance_criteria: [여섯 번째는 429다]\n    allowed_paths: [internal/limit/]\n",
    );
    let (code, out, _) = p.apply();
    assert_eq!(code, 0);
    assert_eq!(out.matches("만듦").count(), 1, "{out}");
    assert!(p.tasks()["CHK-5.md"].contains("blocked_by:\n    - CHK-2\n"));
}

/// 하나라도 못 만들 것이 있으면 하나도 만들지 않는다.
#[test]
fn nothing_is_made_when_one_task_reads_differently() {
    let p = Project::new();
    for (from, to, why) in [
        // 닫지 않은 코드 블록과 주석이 뒤의 절을 가져간다
        (
            "대로 만든다. 사용자는",
            "대로 만든다.\n      ```\n      사용자는",
            "acceptance_criteria가 계획과 다릅니다",
        ),
        (
            "대로 만든다. 사용자는",
            "대로 만든다.\n\n      <!-- 사용자는",
            "일감 \"login-api\"",
        ),
        // 목록 항목의 체크박스로 읽히는 글자
        (
            "- 틀린 비밀번호는",
            "- \"[x] 틀린 비밀번호는",
            "acceptance_criteria가 계획과 다릅니다",
        ),
        // 표시가 둘이면 어느 일감인지 정할 수 없다
        (
            "대로 만든다. 사용자는",
            "대로 만든다.\n\n      - 계획 `login`의 일감 `login-page`\n\n      사용자는",
            "계획의 표시를 읽지 못합니다",
        ),
        (
            "대로 만든다. 사용자는",
            "대로 만든다. planted-token-value 사용자는",
            "비밀값이 들어 있습니다",
        ),
        (
            "  - path: db/schema.sql",
            "  - path: db/other.sql",
            "계약 파일이 main에 없습니다: \"db/other.sql\"",
        ),
        (
            "  - path: db/schema.sql",
            "  - path: db",
            "계약 파일이 main에 없습니다: \"db\"",
        ),
        // 고정한 값이 지금 base와 다르거나, 고정하지 않았다
        (
            "    sha256: f39d",
            "    sha256: 0000",
            "main의 지금 값 f39db8e8ede3dc2457c613e2a304e6d478f6e5ec660e4746464f41e76ac77006",
        ),
        (
            "    sha256: afc07ac2749a06495b5d29a95c01e2ef3e510949053633da3f0df96cd93ec630\n",
            "",
            "\"db/schema.sql\"에 sha256이 없습니다 (main의 지금 값 afc07ac2749a06495b5d29a95c01e2ef3e510949053633da3f0df96cd93ec630)",
        ),
        // 본문에 계약처럼 읽히는 줄이 있어도 계획의 절만 본다. 표시가 먼저 나오면 만들지 않는다
        (
            "대로 만든다. 사용자는",
            "대로 만든다.\n\n      - 계획 `x`의 일감 `y`\n      - 계약 `a`의 SHA-256 `0000`\n\n      사용자는",
            "contracts가 계획과 다릅니다",
        ),
        (
            "version: 1\nid: login",
            "version: 1",
            "계획에 id가 없습니다",
        ),
        (
            "  - id: login-page",
            "  - id: login-api",
            "일감 id가 겹칩니다",
        ),
    ] {
        let mut plan = login();
        assert!(plan.contains(from), "{from}");
        plan = plan.replace(from, to);
        if to.contains("\"[x]") {
            plan = plan.replace(
                "- \"[x] 틀린 비밀번호는 맞지 않는다",
                "- \"[x] 틀린 비밀번호는 맞지 않는다\"",
            );
        }
        write(&p.at("plan.yaml"), &plan);
        let said = p.refused();
        assert!(said.contains(why), "{to}: {said}");
        assert!(!said.contains(SECRET), "{said}");
    }
}

#[test]
fn the_base_decides_contracts_and_required_sections() {
    let p = Project::new();
    // 작업 폴더에만 있고 올리지 않은 파일, 다른 파일을 가리키는 링크는 계약이 아니다
    fs::remove_file(p.at("source/db/schema.sql")).unwrap();
    symlink("../api/login.yaml", p.at("source/db/schema.sql")).unwrap();
    p.commit();
    assert!(p.refused().contains("main에 없습니다: \"db/schema.sql\""));
    fs::remove_file(p.at("source/db/schema.sql")).unwrap();
    write(&p.at("source/db/schema.sql"), "-- users\n");
    assert!(p.refused().contains("main에 없습니다: \"db/schema.sql\""));

    write(
        &p.at("source/.factory.yaml"),
        "verify:\n  - 'true'\nrequired_sections: [배경]\n",
    );
    p.commit();
    let said = p.refused();
    assert_eq!(
        said.matches("설명에 `## 배경` 절이 없습니다.").count(),
        4,
        "{said}"
    );
}

#[test]
fn other_trackers_folders_and_marks_in_two_places_are_refused() {
    let p = Project::new();
    let (code, _, err) = p.factory(&["-C", ".", "plan", "apply", "plan.yaml"]);
    assert_eq!(code, 1);
    assert!(err.contains("-C와 함께 쓰지 않습니다"), "{err}");

    assert_eq!(p.apply().0, 0);
    let copy = fs::read_to_string(p.at("tasks/CHK-2.md")).unwrap();
    write(&p.at("tasks/CHK-9.md"), &copy);
    let said = p.refused();
    assert!(said.contains("여럿에 있습니다: CHK-2, CHK-9"), "{said}");

    // 주소에 닿지 않고 거절한다
    let jira = "tracker: {kind: jira, site: 'https://jira.invalid', project: P, allowed_authors: [a], statuses: {ready: R, in_progress: I, review: V}}";
    p.config(jira);
    let mut command = Command::new(env!("CARGO_BIN_EXE_factory"));
    command
        .args(["plan", "apply", "plan.yaml"])
        .current_dir(&p.0 .0);
    command
        .env("JIRA_EMAIL", "a@example.com")
        .env("JIRA_API_TOKEN", "token-value");
    let out = command.output().unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success());
    assert!(
        err.contains("tracker.kind jira에는 계획을 쓸 수 없습니다"),
        "{err}"
    );
}

// --- 도중에 끊긴 만들기 ---

/// `at`번째 만들기를 끊는 로컬 창구다. `after`면 만든 뒤에, 아니면 만들기 전에 끊는다.
struct Cut {
    inner: localmd::Tracker,
    at: usize,
    after: bool,
    asked: AtomicUsize,
}

impl Tracker for Cut {
    fn list_ready(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.inner.list_ready(cx)
    }
    fn list_review(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.inner.list_review(cx)
    }
    fn get(&self, cx: &Cancel, id: &str) -> Result<Task, RoleError> {
        self.inner.get(cx, id)
    }
    fn create(&self, _: &Cancel, _: &Masked, _: &Masked) -> Result<Created, RoleError> {
        panic!("제목으로 찾는 만들기를 부름")
    }
    fn set_status(&self, _: &Cancel, _: &str, _: Status) -> Result<(), RoleError> {
        panic!("상태를 바꿈")
    }
    fn comment(&self, _: &Cancel, _: &str, _: &Masked) -> Result<(), RoleError> {
        panic!("코멘트를 씀")
    }
}

impl PlanTracker for Cut {
    fn planned(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.inner.planned(cx)
    }
    fn preview(&self, draft: &PlanDraft) -> Result<Task, RoleError> {
        self.inner.preview(draft)
    }
    fn create_planned(&self, cx: &Cancel, draft: &PlanDraft) -> Result<String, RoleError> {
        let cut = self.asked.fetch_add(1, Ordering::Relaxed) == self.at;
        if cut && !self.after {
            return Err(RoleError::Transport("끊김".into()));
        }
        let made = self.inner.create_planned(cx, draft);
        if cut {
            return Err(RoleError::Transport("끊김".into()));
        }
        made
    }
    fn lag(&self) -> SignedDuration {
        self.inner.lag()
    }
}

fn plan() -> Plan {
    read(&login())
}

#[test]
fn a_cut_apply_goes_on_without_making_a_task_twice() {
    // 기다리는 일감이 먼저 적힌 계획이다
    let mut plan = plan();
    plan.tasks.reverse();
    for at in 0..4 {
        for after in [false, true] {
            let dir = Dir::new();
            let tracker = Cut {
                inner: localmd::Tracker {
                    dir: dir.0.clone(),
                    now,
                },
                at,
                after,
                asked: AtomicUsize::new(0),
            };
            let masker = Masker::new(&Secrets::default());
            let deps = PlanDeps {
                tracker: &tracker,
                masker: &masker,
                notes: PlanNotes {
                    path: dir.0.join("notes/login.json"),
                },
                now,
            };
            let cx = Cancel::new();
            let (done, ended) = apply(&cx, &deps, &plan, &[]);
            assert_eq!(done.len(), at);
            assert!(ended.unwrap_err()[0].as_str().contains("끊김"));
            let (done, ended) = apply(&cx, &deps, &plan, &[]);
            assert_eq!(ended, Ok(()), "{at} {after}");
            let made = done.iter().filter(|d| d.created).count();
            assert_eq!(made, 4 - at - usize::from(after), "{at} {after}");
            assert!(done.iter().all(|d| d.differs.is_empty()), "{done:?}");
            let tasks = tracker.inner.planned(&cx).unwrap();
            assert_eq!(tasks.len(), 4, "{at} {after}");
            let id = |name: &str| done.iter().find(|d| d.id == name).unwrap().task.clone();
            let e2e = tasks.iter().find(|t| t.id == id("login-e2e")).unwrap();
            assert_eq!(e2e.blocked_by, [id("login-api"), id("login-page")]);
            assert!(tasks.iter().all(|t| t.status == Status::Draft));
        }
    }
}

/// 고른 이름이 본문에 적히고, 설정에 없는 이름이면 하나도 만들지 않는다. 명령은 어디에도 옮기지 않는다.
#[test]
fn the_agent_name_goes_into_the_task() {
    let p = Project::new();
    p.edit(
        "plan.yaml",
        "  - id: login-api\n",
        "  - id: login-api\n    agent: careful\n",
    );
    let why = "일감 \"login-api\"의 agent가 프로젝트 설정의 agents에 없습니다: \"careful\"";
    assert!(p.refused().contains(why));

    p.config("agents: {careful: [secret-command, -p]}\ntracker: {kind: localmd}");
    let (code, out, err) = p.apply();
    assert_eq!(code, 0, "{out}{err}");
    let tasks = p.tasks();
    for (name, text) in &tasks {
        let named = text.ends_with("\n- 에이전트 `careful`\n");
        assert_eq!(named, name == "CHK-2.md", "{text}");
        assert!(!text.contains("secret-command"), "{text}");
    }
    let status = || p.factory(&["plan", "status", "plan.yaml"]).1;
    assert!(!status().contains("계획과 다름"));
    p.edit("tasks/CHK-2.md", "`careful`", "`quick`");
    p.edit(
        "tasks/CHK-3.md",
        "## 계획\n",
        "## 계획\n\n- 에이전트 `careful`\n",
    );
    let out = status();
    assert_eq!(out.matches("계획과 다름: agent\t").count(), 1, "{out}");
}

/// 둘이 함께 만들지 않는다.
#[test]
fn apply_waits_for_the_state_folder() {
    let p = Project::new();
    fs::create_dir(p.at(".factory")).unwrap();
    let held = host::lock(&p.at(".factory")).unwrap();
    p.refused();
    drop(held);
    assert_eq!(p.apply().0, 0);
}

/// 신호를 받으면 다음 일감을 만들지 않는다.
#[test]
fn a_stopped_apply_makes_nothing_more() {
    let p = Project::new();
    let tracker = localmd::Tracker {
        dir: p.at("tasks"),
        now,
    };
    let masker = Masker::new(&Secrets::default());
    let deps = PlanDeps {
        tracker: &tracker,
        masker: &masker,
        notes: PlanNotes {
            path: p.at("notes.json"),
        },
        now,
    };
    let cx = Cancel::new();
    cx.stop();
    let (done, ended) = apply(&cx, &deps, &plan(), &[]);
    assert!(done.is_empty() && ended.is_err());
    assert!(p.tasks().is_empty());
}

// --- 지금 ---

#[test]
fn status_reads_the_tracker_and_the_journal_and_writes_nothing() {
    let p = Project::new();
    let status = || p.factory(&["plan", "status", "plan.yaml"]);
    let (code, out, err) = status();
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(
        out.starts_with("일감 4개: 없음 4\n  password-hash\t없음\t일감 -\t-\t비밀번호 해시를 만들고 견주는 함수\n"),
        "{out}"
    );
    assert!(!p.at(".factory").exists());
    assert!(p.tasks().is_empty());

    assert_eq!(p.apply().0, 0);
    p.edit("tasks/CHK-1.md", "status: draft", "status: done");
    p.edit("tasks/CHK-2.md", "status: draft", "status: in_progress");
    p.edit("tasks/CHK-4.md", "status: draft", "status: ready");
    p.edit(
        "tasks/CHK-4.md",
        "title: 화면에서",
        "title: 바꾼 제목, 화면에서",
    );
    let db = Connection::open(p.at(".factory/journal.db")).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch(include_str!("../../../testdata/journal/go-schema.sql"))
        .unwrap();
    db.execute_batch(
        "INSERT INTO runs (task_id, title, started_at, ended_at, outcome, cause, url) VALUES
         ('CHK-1', '하나', 1, 2, 'escalated', 'verify', ''),
         ('CHK-1', '하나', 3, 4, 'published', '', 'https://example.com/1'),
         ('CHK-2', '둘', 5, 6, 'escalated', 'secret_leak', 'planted-token-value'),
         ('T-9', '계획 밖', 7, 8, 'failed', '', '');",
    )
    .unwrap();
    drop(db);
    let before = p.tasks();
    // 다른 명령이 도는 중에도 읽는다
    let _held = host::lock(&p.at(".factory")).unwrap();
    let (code, out, err) = status();
    assert_eq!((code, err.as_str()), (0, ""));
    let want = "일감 4개: 접수 전 1, 앞 일감 대기 1, 사람 차례 1, 끝남 1\n\
        \x20 password-hash\t끝남\t일감 CHK-1\tpublished\t비밀번호 해시를 만들고 견주는 함수\t<tasks>/CHK-1.md\thttps://example.com/1\n\
        \x20 login-api\t사람 차례\t일감 CHK-2\tescalated(secret_leak)\t로그인 API\t<tasks>/CHK-2.md\t***\n\
        \x20 login-page\t접수 전\t일감 CHK-3\t-\t로그인 화면\t<tasks>/CHK-3.md\n\
        \x20 login-e2e\t앞 일감 대기\t일감 CHK-4\t-\t화면에서 API까지 이어지는 테스트\t기다림: login-api, login-page\t계획과 다름: title\t<tasks>/CHK-4.md\n";
    let tasks = p.at("tasks").display().to_string();
    assert_eq!(out.replace(&tasks, "<tasks>"), want);
    assert_eq!(p.tasks(), before);

    write(&p.at("tasks/CHK-9.md"), &before["CHK-2.md"]);
    let (code, out, err) = status();
    assert_eq!(code, 1);
    assert!(out.contains("여럿에 있습니다: CHK-2, CHK-9"), "{out}");
    assert!(err.contains("상태를 알 수 없습니다"), "{err}");
}

/// 계획에 고정한 값과 일감에 적힌 값 가운데 어느 것이든 지금 base와 다르면 다시 볼 일감이다.
#[test]
fn status_marks_the_tasks_whose_contract_changed() {
    let p = Project::new();
    assert_eq!(p.apply().0, 0);
    p.edit("tasks/CHK-1.md", "status: draft", "status: done");
    let status = || {
        let (code, out, err) = p.factory(&["plan", "status", "plan.yaml"]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        out
    };
    assert!(!status().contains("계약이 바뀜"));

    write(&p.at("source/api/login.yaml"), "openapi: 3.2.0\n");
    fs::remove_file(p.at("source/db/schema.sql")).unwrap();
    p.commit();
    let out = status();
    let first = out.lines().next().unwrap();
    assert_eq!(first, "일감 4개: 접수 전 3, 끝남 1\t계약이 바뀜 4");
    for line in out.lines().skip(1) {
        let note = "\t계약이 바뀜: api/login.yaml, db/schema.sql\t";
        assert!(line.contains(note), "{line}");
    }
    // 아직 만들지 않은 일감은 계획에 적은 값으로 본다
    let made = p.tasks();
    for name in made.keys() {
        fs::remove_file(p.at("tasks").join(name)).unwrap();
    }
    let out = status();
    assert!(
        out.starts_with("일감 4개: 없음 4\t계약이 바뀜 4\n"),
        "{out}"
    );
    for (name, text) in &made {
        write(&p.at("tasks").join(name), text);
    }

    // 새 계약으로 본 일감만 남은 표시에서 빠진다
    p.git(&["revert", "--no-edit", "HEAD"]);
    write(&p.at("source/api/login.yaml"), "openapi: 3.2.0\n");
    p.commit();
    let old = "f39db8e8ede3dc2457c613e2a304e6d478f6e5ec660e4746464f41e76ac77006";
    let new = "5e78bc6b2069bad79703012b5c3b9a1eb353cfab9fdd5e1689bf7d046094d7b1";
    p.edit("plan.yaml", old, new);
    p.edit("tasks/CHK-2.md", old, new);
    let out = status();
    let changed = |id: &str| {
        let line = out.lines().find(|l| l.contains(id)).unwrap();
        (
            line.contains("\t계약이 바뀜: api/login.yaml\t"),
            line.contains("\t계획과 다름: contracts\t"),
        )
    };
    assert!(out.contains("\t계약이 바뀜 3\n"), "{out}");
    assert_eq!(changed("CHK-1"), (true, true));
    assert_eq!(changed("CHK-2"), (false, false));

    // base를 읽지 못하면 바뀌지 않은 것처럼 보이지 않는다
    fs::rename(p.at("source"), p.at("gone")).unwrap();
    let (code, out, err) = p.factory(&["plan", "status", "plan.yaml"]);
    assert_eq!(code, 1);
    assert!(out.contains("계약 파일 읽기"), "{out}");
    assert!(err.contains("상태를 알 수 없습니다"), "{err}");
}

/// 현황 페이지에서 계획의 일감을 늘어놓은 표의 칸이다. 태그는 지운다.
fn rows(html: &str) -> Vec<Vec<String>> {
    let Some((_, plan)) = html.split_once("<th>선행 일감</th>") else {
        return Vec::new();
    };
    let plan = plan.split("</table>").next().unwrap();
    let text = |cell: &str| {
        let parts = cell.split('<').map(|p| p.rsplit('>').next().unwrap());
        parts.collect::<String>()
    };
    let cells = |row: &str| row.split("<td>").skip(1).map(text).collect();
    plan.split("<tr>").skip(1).map(cells).collect()
}

/// 페이지의 계획 집계는 저널과 창구의 값이고, `plan status`와 같은 답이다.
#[test]
fn the_page_counts_the_plan_from_the_journal() {
    let p = Project::new();
    p.edit("plan.yaml", "title: 로그인 API", "title: <b>로그인</b> API");
    assert_eq!(p.apply().0, 0);
    p.edit("tasks/CHK-1.md", "status: draft", "status: done");
    p.edit("tasks/CHK-2.md", "status: draft", "status: in_progress");
    p.edit("tasks/CHK-3.md", "status: draft", "status: review");
    p.edit("tasks/CHK-4.md", "status: draft", "status: ready");
    let board = |args: &[&str]| {
        let _ = fs::remove_file(p.at("board.html"));
        let said = p.factory(&[&["board", "-out", "board.html"], args].concat());
        (fs::read_to_string(p.at("board.html")).unwrap(), said)
    };
    let with_plan = ["-plan", "plan.yaml"];

    // 저널이 아직 없으면 창구만 보고 센 것이라고 적는다
    let (html, said) = board(&with_plan);
    assert_eq!(said.0, 0, "{said:?}");
    assert!(
        html.contains("저널이 아직 없어 창구의 상태만으로 셈"),
        "{html}"
    );

    let journal = p.at(".factory/journal.db");
    let db = Connection::open(&journal).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch(include_str!("../../../testdata/journal/go-schema.sql"))
        .unwrap();
    let (html, _) = board(&with_plan);
    assert!(
        html.contains("저널에 실행이 없어 창구의 상태만으로 셈"),
        "{html}"
    );

    db.execute_batch(&format!(
        "INSERT INTO runs (task_id, title, started_at, ended_at, outcome, cause, url) VALUES
         ('CHK-1', '하나', 1, 2, 'published', '', 'https://example.com/1'),
         ('CHK-2', '둘', 3, 4, 'published', '', ''),
         ('CHK-2', '둘', 5, 6, 'escalated', '<i>{SECRET}', ''),
         ('CHK-3', '셋', 7, 8, 'published', '', '');"
    ))
    .unwrap();
    write(&p.at("source/api/login.yaml"), "openapi: 3.2.0\n");
    p.commit();
    let (html, said) = board(&with_plan);
    assert_eq!((said.0, said.2.as_str()), (0, ""), "{said:?}");
    for (name, n) in [
        ("전체", 4),
        ("끝남", 1),
        ("진행 중", 1),
        ("막힘", 1),
        ("대기", 1),
        ("계약이 바뀜", 4),
    ] {
        let count = format!("<dt>{name}</dt><dd>{n}</dd>");
        assert!(html.contains(&count), "{count}: {html}");
    }
    let status = p.factory(&["plan", "status", "plan.yaml"]).1;
    let latest = Reader::open(&journal).unwrap().latest().unwrap();
    let all = rows(&html);
    assert_eq!(all.len(), 4, "{html}");
    for (row, line) in all.iter().zip(status.lines().skip(1)) {
        let said: Vec<&str> = line.trim().split('\t').collect();
        // 이름, 자리, 창구의 일감이 `plan status`와 같다
        let task = said[2].strip_prefix("일감 ").unwrap();
        assert_eq!([&*row[0], &*row[2], &*row[5]], [said[0], said[1], task]);
        // 마지막 실행은 저널의 값이다
        let run = latest.iter().find(|r| r.task_id == task);
        let run = run.map_or("기록 없음".into(), |r| match r.cause.as_str() {
            "" => r.outcome.clone(),
            _ => format!("{}, 원인 &lt;i&gt;***", r.outcome),
        });
        assert_eq!(row[6], run, "{row:?}");
        assert_eq!(row[7], "api/login.yaml", "{row:?}");
    }
    assert_eq!(all[1][1], "&lt;b&gt;로그인&lt;/b&gt; API");
    assert_eq!(
        all[3][3],
        "login-api (끝나지 않음), login-page (끝나지 않음)"
    );
    assert_eq!(all[1][3], "password-hash");
    assert!(!html.contains(SECRET) && !html.contains("<b>"));

    // 계획을 주지 않으면 창구와 base를 보지 않는다
    fs::rename(p.at("source"), p.at("gone")).unwrap();
    let (html, said) = board(&[]);
    assert_eq!(said.0, 0, "{said:?}");
    assert!(
        rows(&html).is_empty() && !html.contains("계약이 바뀜"),
        "{html}"
    );

    // 읽지 못한 것이 있으면 지어낸 수를 보이지 않고 저널의 현황은 그대로 보인다
    let refused = |why: &str, journal_too: bool| {
        let (html, said) = board(&with_plan);
        assert_eq!(said.0, 1, "{said:?}");
        assert!(html.contains(why), "{why}: {html}");
        assert!(
            rows(&html).is_empty() && !html.contains("<dt>전체</dt>"),
            "{html}"
        );
        assert_eq!(html.contains("<h4>"), journal_too, "{html}");
    };
    refused("계약 파일 읽기", true);
    fs::rename(p.at("gone"), p.at("source")).unwrap();
    let plan = fs::read_to_string(p.at("plan.yaml")).unwrap();
    write(&p.at("plan.yaml"), "version: 1\n");
    refused("tasks가 비어 있습니다", true);
    write(&p.at("plan.yaml"), &plan);
    fs::rename(p.at("tasks"), p.at("moved")).unwrap();
    refused("창구의 일감 읽기", true);
    fs::rename(p.at("moved"), p.at("tasks")).unwrap();
    db.execute_batch("ALTER TABLE runs DROP COLUMN cause;")
        .unwrap();
    refused("저널을 읽지 못해 셈하지 않음", false);

    // 계획은 프로젝트 하나의 것이다
    for name in ["a", "b"] {
        write(&p.at(&format!("many/{name}/factory.yaml")), "");
    }
    fs::remove_file(p.at("board.html")).unwrap();
    let said = p.factory(&[
        "-C",
        "many",
        "board",
        "-out",
        "board.html",
        "-plan",
        "plan.yaml",
    ]);
    assert_eq!(said.0, 1, "{said:?}");
    assert!(said.2.contains("-plan은 프로젝트 하나에만"), "{said:?}");
    assert!(!p.at("board.html").exists());
}

/// 창구의 상태와 마지막 실행의 결과마다 자리가 정해진다.
#[test]
fn the_stage_follows_the_tracker_and_the_last_run() {
    let plan = read(
        "version: 1\nid: p\nrequirements: [{id: R, text: r}]\ntasks:\n\
         \x20 - {id: a, title: A, requirements: [R], acceptance_criteria: [x], allowed_paths: [a/]}\n\
         \x20 - {id: b, title: B, blocked_by: [a], acceptance_criteria: [x], allowed_paths: [b/]}\n",
    );
    let task = |id: &str, name: &str, status: Status| Task {
        id: id.into(),
        title: name.to_uppercase(),
        body: format!("- 계획 `p`의 일감 `{name}`"),
        status,
        priority: 3,
        milestone: String::new(),
        blocked_by: Vec::new(),
        url: String::new(),
        author: String::new(),
        bug: false,
    };
    use Status::{Done, Draft, InProgress, Ready, Review};
    for (first, second, outcome, stage) in [
        (Done, Draft, None, Stage::Draft),
        (Done, Ready, None, Stage::Ready),
        (Review, Ready, None, Stage::Waiting),
        (Draft, Ready, None, Stage::Waiting),
        (Done, Ready, Some("blocked"), Stage::Handed),
        (Done, Ready, Some("escalated"), Stage::Ready),
        (Done, InProgress, None, Stage::Running),
        (Done, InProgress, Some(""), Stage::Running),
        (Done, InProgress, Some("interrupted"), Stage::Running),
        (Done, InProgress, Some("escalated"), Stage::Handed),
        (Done, InProgress, Some("failed"), Stage::Handed),
        (Done, InProgress, Some("no_change"), Stage::Handed),
        (Done, Review, Some("published"), Stage::Review),
        (Done, Done, Some("escalated"), Stage::Done),
    ] {
        let tasks = [task("1", "a", first), task("2", "b", second)];
        let run = |outcome: &str| LastRun {
            task: "2".into(),
            outcome: outcome.into(),
            ..LastRun::default()
        };
        let runs: Vec<LastRun> = outcome.map(run).into_iter().collect();
        let all = standings(&plan, &tasks, &runs, &Contents::new()).unwrap();
        assert_eq!(all[1].stage, stage, "{first:?} {second:?} {outcome:?}");
        assert_eq!(all[1].waits.is_empty(), first == Done);
        assert_eq!(all[0].run, None);
        assert_eq!(tally(&all).values().sum::<usize>(), 2);
    }
    let all = standings(&plan, &[], &[], &Contents::new()).unwrap();
    assert_eq!(tally(&all), BTreeMap::from([(Stage::Missing, 2)]));
}

/// GitHub에서 본문을 고치면 줄 끝이 CRLF가 된다. 코드 블록에 옮겨 적은 표시는 계획의 일감이 아니다.
#[test]
fn a_task_is_read_as_the_factory_reads_it() {
    let plan = plan();
    let hash = &plan.tasks[0];
    let made = body(&plan, hash);
    let task = |id: &str, body: String| Task {
        id: id.into(),
        title: hash.title.clone(),
        body,
        status: Status::Draft,
        priority: 3,
        milestone: String::new(),
        blocked_by: Vec::new(),
        url: String::new(),
        author: String::new(),
        bug: false,
    };
    let tasks = [
        task("1", format!("```\n{made}```\n")),
        task("2", made.replace('\n', "\r\n")),
    ];
    let all = standings(&plan, &tasks, &[], &Contents::new()).unwrap();
    assert_eq!(all[0].task.as_ref().unwrap().id, "2");
    assert_eq!(all[0].differs, Vec::<&str>::new());
}

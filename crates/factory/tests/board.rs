//! 현황 페이지. 저널을 만들어 두고 빌드한 `factory`를 돌린 뒤 파일을 읽는다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::fs::{self, Permissions};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use journal::{BoardRow, Reader};
use rusqlite::Connection;

const SCHEMA: &str = include_str!("../../../testdata/journal/go-schema.sql");
const FIXTURE: &str = include_str!("../../../testdata/journal/fixture.sql");
const SECRET: &str = "planted-token-value";
/// 설정의 `agent_env`에 적은 프로젝트만 아는 비밀값이다.
const APP_SECRET: &str = "planted&app-value";

/// 프로젝트들의 폴더. 끝나면 지운다.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-board-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir.canonicalize().unwrap())
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// 설정만 있고 저널은 없는 프로젝트다.
    fn project(&self, name: &str) -> PathBuf {
        let state = self.at(name).join(".factory");
        fs::create_dir_all(&state).unwrap();
        let config = "repo: {url: source, base: main}\ntracker: {kind: localmd}\npublisher: {kind: local}\n\
                      notifier: {kind: log}\nsandbox: {kind: host}\nagent: {command: [agent]}\nreviewer: {command: [agent]}\n";
        fs::write(self.at(name).join("factory.yaml"), config).unwrap();
        state.join("journal.db")
    }

    fn journal(&self, name: &str, sql: &str) -> PathBuf {
        let path = self.project(name);
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "wal").unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(sql).unwrap();
        path
    }

    fn factory(&self, args: &[&str]) -> (i32, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_factory"));
        command.args(args).current_dir(&self.0).env_clear();
        command.env("HOME", &self.0).env("TZ", "Asia/Seoul");
        command
            .env("GITHUB_TOKEN", SECRET)
            .env("APP_KEY", APP_SECRET);
        let out = command.output().unwrap();
        let text = |raw| String::from_utf8(raw).unwrap();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// `-C`로 만든 페이지다.
    fn page(&self, code: i32) -> String {
        let said = self.factory(&["-C", ".", "board", "-out", "board.html"]);
        assert_eq!(said.0, code, "{said:?}");
        fs::read_to_string(self.at("board.html")).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// `start`와 그 뒤의 `end` 사이다.
fn between<'a>(html: &'a str, start: &str, end: &str) -> &'a str {
    let (_, rest) = html.split_once(start).unwrap_or_else(|| panic!("{start}"));
    rest.split_once(end).unwrap().0
}

/// 한 묶음에 나온 일감의 글이다.
fn cards<'a>(html: &'a str, class: &str) -> Vec<&'a str> {
    let Some((_, group)) = html.split_once(&format!("class=\"group {class}\"")) else {
        return Vec::new();
    };
    let group = group.split("class=\"group ").next().unwrap();
    group.split("<article>").skip(1).collect()
}

#[test]
fn the_page_says_what_the_journal_says() {
    let dir = Dir::new();
    let journal = dir.journal("app", FIXTURE);
    let before = fs::read(&journal).unwrap();
    let html = dir.page(0);
    assert_eq!(fs::read(&journal).unwrap(), before);

    let board = Reader::open(&journal).unwrap().board().unwrap();
    let id = |card: &&str| between(card, "<h4><span class=\"t\">", "</span>").to_string();
    for (class, label, rows) in [
        ("blocked", "사람 차례", &board.blocked),
        ("waiting", "검토 대기", &board.waiting),
        ("running", "도는 중", &board.running),
    ] {
        let mut shown: Vec<String> = cards(&html, class).iter().map(id).collect();
        shown.reverse(); // 페이지는 나중 것이 먼저다
        let known = |r: &BoardRow| r.task_id.clone();
        assert_eq!(shown, rows.iter().map(known).collect::<Vec<_>>(), "{class}");
        let count = format!("<dt>{label}</dt><dd>{}</dd>", rows.len());
        assert!(html.contains(&count), "{count}");
    }
    for count in [
        "병합</dt><dd>1",
        "병합 없이 닫힘</dt><dd>1",
        "그 밖</dt><dd>4",
    ] {
        assert!(html.contains(count), "{count}");
    }

    // 일감 하나: 실행 둘, 단계, 모델, 비용, 주소, 앞 실행의 멈춘 원인
    let waiting = cards(&html, "waiting");
    let task = waiting.iter().find(|c| id(c) == "T-1").unwrap();
    for part in [
        "<dt>결과</dt><dd><span class=\"t\">published</span></dd>",
        "<dt>때</dt><dd>2025-12-23 23:44 (",
        "<dt>검증</dt><dd>통과</dd>",
        "<dt>모델</dt><dd><span class=\"t\">model-a</span></dd>",
        "href=\"https://example.com/pr/1?a=1&amp;b=2\"",
        "<summary>실행 2번</summary>",
        "<td>$0.12</td>",
        "원인 <span class=\"t\">review_exhausted</span>",
        "<dt>에이전트 버전</dt><dd>기록 없음</dd>",
    ] {
        assert!(task.contains(part), "{part}\n{task}");
    }
    // 적히지 않은 값은 지어내지 않는다
    let failed = cards(&html, "blocked");
    let failed = failed.iter().find(|c| id(c) == "T-4").unwrap();
    for name in ["검증", "모델", "비용", "검토 요청"] {
        let missing = format!("<dt>{name}</dt><dd>기록 없음</dd>");
        assert!(failed.contains(&missing), "{missing}\n{failed}");
    }
    assert!(failed.contains("원인 기록 없음"));
    assert!(html.contains("제목에 &quot;따옴표&quot;와 &lt;꺾쇠&gt;"));
}

#[test]
fn a_project_that_cannot_be_read_says_why() {
    let dir = Dir::new();
    dir.journal("1-empty", "");
    dir.project("2-missing");
    let html = dir.page(0);
    assert!(html.contains("저널에 실행이 하나도 없음"));
    assert!(html.contains("저널이 아직 없음"));
    assert!(!dir.at("2-missing/.factory/journal.db").exists());
    assert!(!html.contains("<dd>0</dd>"), "빈 성공 화면");

    dir.journal(
        "3-old",
        "ALTER TABLE steps DROP COLUMN model; ALTER TABLE runs DROP COLUMN cause;",
    );
    fs::write(dir.project("4-broken"), "저널이 아님").unwrap();
    dir.project("5-config");
    fs::write(dir.at("5-config/factory.yaml"), "없는키: 1\n").unwrap();
    dir.journal("6-good", FIXTURE);
    let html = dir.page(1);
    assert!(html.contains("형식이 낡아 읽지 못함. 없는 열: runs.cause, steps.model"));
    assert!(html.contains("factory의 저널이 아님"));
    assert!(html.contains("없는키"));
    assert_eq!(html.matches("class=\"reason\"").count(), 5);
    assert!(html.contains("<dt>사람 차례</dt><dd>4</dd>"), "{html}");
}

#[test]
fn the_page_is_as_closed_as_the_journals() {
    let dir = Dir::new();
    let (a, b) = (dir.journal("a", FIXTURE), dir.journal("b", ""));
    for (first, second, want) in [
        (0o644, 0o644, 0o644),
        (0o600, 0o644, 0o600),
        (0o664, 0o640, 0o640),
    ] {
        fs::set_permissions(&a, Permissions::from_mode(first)).unwrap();
        fs::set_permissions(&b, Permissions::from_mode(second)).unwrap();
        dir.page(0);
        assert_eq!(mode(&dir.at("board.html")), want);
    }
    let alone = Dir::new();
    alone.project("none");
    alone.page(0);
    assert_eq!(mode(&alone.at("board.html")), 0o600);
}

#[test]
fn only_its_own_page_is_replaced() {
    let dir = Dir::new();
    let journal = dir.journal("app", FIXTURE);
    let before = fs::read(&journal).unwrap();
    symlink(&journal, dir.at("link.html")).unwrap();
    fs::write(dir.at("empty.html"), "").unwrap();
    for to in [
        "app/.factory/journal.db",
        "app/factory.yaml",
        "link.html",
        "empty.html",
        "app",
        "없는 폴더/board.html",
    ] {
        let (code, out, _) = dir.factory(&["-c", "app/factory.yaml", "board", "-out", to]);
        assert_eq!((code, out.as_str()), (1, ""), "{to}");
    }
    assert_eq!(fs::read(&journal).unwrap(), before);
    for args in [vec!["board"], vec!["board", "-out", "b.html", "더"]] {
        assert_eq!(dir.factory(&[&["-C", "."], &args[..]].concat()).0, 1);
    }
    assert!(!dir.at("b.html").exists());

    // `-c`의 기본값에서도 프로젝트의 이름이 나오고, 두 번째에는 바꿔 쓴다
    dir.journal("solo", "");
    fs::copy(dir.at("app/factory.yaml"), dir.at("factory.yaml")).unwrap();
    for _ in 0..2 {
        let said = dir.factory(&["board", "-out", "one.html"]);
        assert_eq!((said.0, said.1.as_str()), (0, "만듦\tone.html\n"));
    }
    let name = dir.0.file_name().unwrap().to_str().unwrap();
    let html = fs::read_to_string(dir.at("one.html")).unwrap();
    assert!(html.contains(&format!("<h2 class=\"t\">{name}</h2>")));
    let left = fs::read_dir(&dir.0).unwrap();
    let left = left.filter(|e| {
        e.as_ref()
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.')
    });
    assert_eq!(left.count(), 0, "임시 파일이 남음");
}

#[test]
fn known_secrets_are_hidden_again() {
    let dir = Dir::new();
    let sql = format!(
        "INSERT INTO runs (task_id, title, started_at, ended_at, outcome, detail, url) VALUES
         ('T-1', '{SECRET} {APP_SECRET}', 1, 2, 'failed', '{APP_SECRET}', 'https://example.com/{SECRET}');"
    );
    dir.journal("app", &sql);
    // 비밀값을 아는 프로젝트와 그 글이 든 저널의 프로젝트가 다르다
    dir.project("other");
    let config = dir.at("other/factory.yaml");
    let text = fs::read_to_string(&config).unwrap();
    let text = text.replace(
        "{kind: host}",
        "{kind: docker, image: x, agent_env: [APP_KEY]}",
    );
    fs::write(&config, text).unwrap();
    let html = dir.page(0);
    assert!(!html.contains("app-value"), "{html}");
    assert!(!html.contains(SECRET) && html.contains("https://example.com/***"));
}

#[test]
fn a_reason_is_shown_once() {
    let dir = Dir::new();
    let sql = "INSERT INTO runs (task_id, title, started_at, ended_at, outcome, detail) VALUES
         ('T-1', '두 번 멈춤', 1, 2, 'failed', '앞의 사유'), ('T-1', '두 번 멈춤', 3, 4, 'failed', '나중 사유');";
    dir.journal("app", sql);
    let html = dir.page(0);
    for why in ["앞의 사유", "나중 사유"] {
        assert_eq!(html.matches(why).count(), 1, "{why}");
    }
}

//! 끝난 실행 보내기(`factory trace`). 빌드한 `factory`를 이 컴퓨터의 가짜 수신기에 대고 돌린다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use factory::config::{Env, ProjectConfig};
use factory::io::trace::Receiver;
use factory::judge::outgoing::{Masker, Secrets};
use factory::judge::trace::{request, Cursor, Source};
use journal::{CoreJournal, Finish, RunMark, StepRecord, TracedRun, TracedStep, Usage};
use rusqlite::Connection;
use serde_json::Value;

const KEYS: [(&str, &str); 2] = [
    ("TRACE_PUBLIC", "pk-planted-public"),
    ("TRACE_SECRET", "sk-planted-secret"),
];

// --- 가짜 수신기 ---

/// 받은 요청 하나.
struct Got {
    path: String,
    authorization: String,
    body: Value,
}

/// 요청마다 `answers`의 다음 것(상태, 더할 헤더, 본문)을 답한다. 다 쓰면 200과 빈 객체다. 프로세스가 끝날 때까지 돈다.
struct Receiving {
    addr: SocketAddr,
    got: Arc<Mutex<Vec<Got>>>,
}

impl Receiving {
    fn new(answers: &[(u16, String, &str)]) -> Receiving {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let got: Arc<Mutex<Vec<Got>>> = Arc::default();
        let seen = Arc::clone(&got);
        let answers = answers
            .iter()
            .map(|(s, h, b)| (*s, h.clone(), b.to_string()));
        let mut answers = answers.collect::<Vec<_>>().into_iter();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut input = BufReader::new(&stream);
                let mut head = Vec::new();
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push(line.trim().to_string());
                }
                let header = |name: &str| {
                    let found = head.iter().filter_map(|l| l.split_once(": "));
                    let mut found = found.filter(|(k, _)| k.eq_ignore_ascii_case(name));
                    found.next().map_or("", |(_, v)| v).to_string()
                };
                let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
                input.read_exact(&mut body).unwrap();
                let got = Got {
                    path: head[0].split(' ').nth(1).unwrap().into(),
                    authorization: header("authorization"),
                    body: serde_json::from_slice(&body).unwrap_or_default(),
                };
                seen.lock().unwrap().push(got);
                let (status, more, body) =
                    answers.next().unwrap_or((200, String::new(), "{}".into()));
                let size = body.len();
                write!(stream, "HTTP/1.1 {status} X\r\nConnection: close\r\n{more}Content-Length: {size}\r\n\r\n{body}").unwrap();
            }
        });
        Receiving { addr, got }
    }

    fn url(&self) -> String {
        format!("http://{}/v1/traces", self.addr)
    }

    fn count(&self) -> usize {
        self.got.lock().unwrap().len()
    }

    /// 받은 span 전부다.
    fn spans(&self) -> Vec<Span> {
        let got = self.got.lock().unwrap();
        got.iter().flat_map(|g| spans(&g.body)).collect()
    }

    /// 받은 실행의 번호다.
    fn runs(&self) -> Vec<String> {
        let spans = self.spans();
        let roots = spans.iter().filter(|s| s.parent.is_empty());
        roots.map(|s| s.attrs["bot.factory.run"].clone()).collect()
    }
}

#[derive(Debug)]
struct Span {
    name: String,
    trace: String,
    id: String,
    parent: String,
    kind: i64,
    status: Value,
    attrs: BTreeMap<String, String>,
}

fn spans(body: &Value) -> Vec<Span> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let all = body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array();
    let span = |s: &Value| Span {
        name: text(&s["name"]),
        trace: text(&s["traceId"]),
        id: text(&s["spanId"]),
        parent: text(&s["parentSpanId"]),
        kind: s["kind"].as_i64().unwrap(),
        status: s["status"].clone(),
        attrs: attrs(&s["attributes"]),
    };
    all.unwrap().iter().map(span).collect()
}

fn attrs(list: &Value) -> BTreeMap<String, String> {
    let list = list.as_array().unwrap().iter();
    let one = |a: &Value| {
        let value = a["value"].as_object().unwrap().values().next().unwrap();
        let value = value.as_str().map_or(value.to_string(), String::from);
        (a["key"].as_str().unwrap().to_string(), value)
    };
    list.map(one).collect()
}

// --- 프로젝트 ---

/// 끝나면 지우는 폴더다. 실제로 일감을 처리할 수 있는 프로젝트가 들어 있다.
struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[derive(Debug)]
struct Said {
    code: i32,
    out: String,
    err: String,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// 비밀값과 사용자의 git 설정을 물려받지 않는 명령이다.
fn run(dir: &Path, program: &str, args: &[&str], env: &[(&str, &str)]) -> Said {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir).env_clear();
    command.env("PATH", std::env::var_os("PATH").unwrap());
    command.env("HOME", dir).envs(KEYS);
    for name in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{name}_NAME"), "t");
        command.env(format!("GIT_{name}_EMAIL"), "t@example.com");
    }
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    command.env("GIT_CONFIG_SYSTEM", "/dev/null");
    let out = command.envs(env.iter().copied()).output().unwrap();
    let text = |raw| String::from_utf8(raw).unwrap();
    Said {
        code: out.status.code().unwrap(),
        out: text(out.stdout),
        err: text(out.stderr),
    }
}

impl Project {
    /// `trace`는 `factory.yaml`에 더할 줄이다.
    fn new(trace: &str) -> Project {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-trace-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        let at = dir.canonicalize().unwrap();
        let project = Project(at.clone());
        let source = at.join("source");
        write(
            &source.join(".factory.yaml"),
            "verify:\n  - test -f hello.txt\n",
        );
        for args in [
            &["init", "--quiet", "-b", "main"][..],
            &["add", "-A"],
            &["commit", "--quiet", "-m", "init"],
        ] {
            assert_eq!(run(&source, "git", args, &[]).code, 0);
        }
        let agent = at.join("agent.sh");
        write(
            &agent,
            "#!/bin/sh\ncat >/dev/null\necho ok > hello.txt\necho 완료\n",
        );
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
        write(
            &at.join("tasks/T-1.md"),
            "---\ntitle: 헬로 추가\nstatus: ready\n---\n설명\n\n## 완료 조건\n\n- hello.txt 파일이 있다\n",
        );
        project.configure(trace);
        project
    }

    fn configure(&self, trace: &str) {
        let (source, agent) = (self.0.join("source"), self.0.join("agent.sh"));
        let (source, agent) = (source.display(), agent.display());
        let text = format!(
            "repo: {{url: {source}, base: main}}\ntracker: {{kind: localmd, owner: example-org, repo: example-repo}}\n\
             publisher: {{kind: local}}\nnotifier: {{kind: log}}\nsandbox: {{kind: host}}\nagent: {{command: [{agent}]}}\n{trace}\n"
        );
        write(&self.0.join("factory.yaml"), &text);
    }

    fn state(&self) -> PathBuf {
        self.0.join(".factory")
    }

    fn path(&self) -> PathBuf {
        self.state().join("journal.db")
    }

    fn sent(&self) -> PathBuf {
        self.state().join("trace-sent.json")
    }

    fn journal(&self) -> CoreJournal {
        fs::create_dir_all(self.state()).unwrap();
        CoreJournal::create(&self.path()).unwrap()
    }

    fn factory(&self, args: &[&str]) -> Said {
        run(&self.0, env!("CARGO_BIN_EXE_factory"), args, &[])
    }
}

fn to(receiving: &Receiving) -> String {
    format!("trace: {{url: {}}}", receiving.url())
}

/// 단계가 둘인 실행을 닫는다. 비용은 에이전트 단계에만 있다.
fn finished(j: &CoreJournal, task: &str, at: i64, outcome: &str, cause: &str, cost: i64) -> i64 {
    let run = j.start(task, "제목", false, at).unwrap();
    close(j, run, at, outcome, cause, cost);
    run
}

fn close(j: &CoreJournal, run: i64, at: i64, outcome: &str, cause: &str, cost: i64) {
    let usage = Usage {
        cost_micros: cost,
        turns: 7,
        model: "claude-example-1",
        prompt_sha: "",
    };
    for (attempt, name, usage) in [
        (0, "accept", Usage::default()),
        (1, "agent", usage),
        (1, "verify", Usage::default()),
    ] {
        let step = StepRecord {
            attempt,
            name,
            ok: name != "verify" || outcome == "published",
            detail: "출력",
            started_at: at + 10,
            ended_at: at + 20,
            usage,
        };
        j.step(run, &step).unwrap();
    }
    let end = Finish {
        outcome,
        cause,
        attempts: 1,
        url: "",
        detail: "사유",
        ended_at: at + 100,
    };
    j.finish(run, &end).unwrap();
}

// --- 보내기 ---

/// 받은 실행의 수와 비용의 합이 저널과 같고, 다시 부르면 늘지 않는다.
#[test]
fn received_runs_and_cost_match_the_journal() {
    let receiving = Receiving::new(&[]);
    let p = Project::new(&format!(
        "trace: {{url: {}, public_key_env: TRACE_PUBLIC, secret_key_env: TRACE_SECRET, environment: local}}",
        receiving.url()
    ));
    let j = p.journal();
    finished(&j, "T-1", 1_000, "published", "", 554_232);
    finished(&j, "T-2", 2_000, "escalated", "verify_exhausted", 1_000_001);
    let open = j.start("T-3", "제목", false, 3_000).unwrap();
    finished(&j, "T-4", 4_000, "escalated", "timeout", 0);
    finished(&j, "T-5", 5_000, "failed", "agent_error", 1);

    // 돌고 있는 실행이 상태 폴더를 잠그고 있어도 보낸다
    let lock = factory::io::host::lock(&p.state()).unwrap();
    let said = p.factory(&["trace"]);
    assert_eq!(
        (said.code, said.out.as_str()),
        (0, "보냄\t4\t남음\t0\n"),
        "{said:?}"
    );
    drop(lock);
    assert_eq!(receiving.runs(), ["1", "2", "4", "5"]);

    let db = Connection::open(p.path()).unwrap();
    let sum = "SELECT COUNT(*), SUM(cost_micros) FROM runs WHERE ended_at IS NOT NULL";
    let (runs, micros): (i64, i64) = db
        .query_row(sum, [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    let spans = receiving.spans();
    assert_eq!(
        spans.iter().filter(|s| s.parent.is_empty()).count() as i64,
        runs,
        "저널의 실행 수"
    );
    let details = spans
        .iter()
        .filter_map(|s| s.attrs.get("langfuse.observation.cost_details"));
    let total = |d: &String| serde_json::from_str::<Value>(d).unwrap()["total"].as_f64();
    let costs: Vec<f64> = details.map(|d| total(d).unwrap()).collect();
    assert_eq!(costs, [0.554232, 1.000001, 0.000001], "모르는 비용은 비움");
    assert_eq!((costs.iter().sum::<f64>() * 1e6).round() as i64, micros);

    let statuses: Vec<_> = spans
        .iter()
        .filter(|s| s.parent.is_empty())
        .map(|s| (s.attrs["bot.execution_status"].as_str(), &s.status["code"]))
        .collect();
    let (none, error) = (&Value::Null, &Value::from(2));
    assert_eq!(
        statuses,
        [
            ("success", none),
            ("undecidable", none),
            ("timeout", error),
            ("failure", error)
        ]
    );
    {
        let got = receiving.got.lock().unwrap();
        assert!(got.iter().all(|g| g.path == "/v1/traces"));
        // base64("pk-planted-public:sk-planted-secret")
        let basic = "Basic cGstcGxhbnRlZC1wdWJsaWM6c2stcGxhbnRlZC1zZWNyZXQ=";
        assert!(got.iter().all(|g| g.authorization == basic));
        let resource = attrs(&got[0].body["resourceSpans"][0]["resource"]["attributes"]);
        assert_eq!(resource["langfuse.environment"], "local");
    }

    let said = p.factory(&["trace"]);
    assert_eq!(said.out, "보냄\t0\t남음\t0\n", "{said:?}");
    // 뒤의 실행보다 늦게 끝난 실행도 빠지지 않는다
    close(&j, open, 6_000, "published", "", 5);
    finished(&j, "T-6", 7_000, "published", "", 5);
    assert_eq!(p.factory(&["trace"]).out, "보냄\t2\t남음\t0\n");
    assert_eq!(receiving.runs()[4..], ["3", "6"]);

    // 자리를 잃으면 처음부터 다시 보내고 id는 그대로다
    let ids = |s: &[Span]| -> BTreeSet<(String, String)> {
        s.iter().map(|s| (s.trace.clone(), s.id.clone())).collect()
    };
    let before = receiving.spans();
    assert_eq!(ids(&before).len(), before.len(), "겹친 id");
    fs::remove_file(p.sent()).unwrap();
    assert_eq!(p.factory(&["trace"]).out, "보냄\t6\t남음\t0\n");
    assert_eq!(ids(&receiving.spans()), ids(&before));
}

/// 저널의 글이 든 열마다 표식을 심고, 나간 속성이 허용 목록과 같은지 본다.
#[test]
fn only_listed_values_leave() {
    let receiving = Receiving::new(&[]);
    let p = Project::new(&to(&receiving));
    let j = p.journal();
    let run = finished(&j, "T-1", 1_000, "escalated", "timeout", 5);
    finished(&j, "T-2", 2_000, "published", "", 5);
    j.findings(
        run,
        1,
        "review",
        &[journal::Finding {
            key: "심은-지문",
            text: "심은 지적",
        }],
        1,
    )
    .unwrap();
    j.context_pages(run, &["심은 페이지.md"], &[]).unwrap();
    let db = Connection::open(p.path()).unwrap();
    db.execute_batch(
        "UPDATE runs SET title='심은 제목', detail='심은 사유', url='https://example.com/심은주소', base_sha='심은base',
         pushed_sha='심은push', merge_sha='심은merge', ci_sha='심은ci', agent_version='심은버전', merged_head='심은head', settled='심은결말';
         UPDATE steps SET detail='심은 출력', prompt_sha='심은지시';
         UPDATE runs SET outcome='심은 결과', cause='심은 원인' WHERE id=2;
         UPDATE steps SET name='심은 단계', model='심은 답 전체' WHERE run_id=2;
         UPDATE runs SET factory_version='rs-pk-planted-public' WHERE id=2;",
    )
    .unwrap();
    // 이름을 알려 준 비밀값은 어느 자리에 있든 가린다
    p.configure(&format!(
        "trace: {{url: {}, public_key_env: TRACE_PUBLIC, secret_key_env: TRACE_SECRET}}",
        receiving.url()
    ));
    let said = p.factory(&["trace"]);
    assert_eq!(said.code, 0, "{said:?}");

    let got = receiving.got.lock().unwrap();
    let raw: String = got.iter().map(|g| g.body.to_string()).collect();
    for planted in ["심은", "제목", "출력", "사유", "planted", "factory-trace-"] {
        assert!(!raw.contains(planted), "{planted}가 나감: {raw}");
    }
    let mut keys = BTreeSet::new();
    for g in got.iter() {
        for s in spans(&g.body) {
            keys.extend(s.attrs.into_keys());
        }
        keys.extend(attrs(&g.body["resourceSpans"][0]["resource"]["attributes"]).into_keys());
    }
    let allowed = [
        "bot.attempt",
        "bot.cost_usd",
        "bot.data_scope",
        "bot.execution_status",
        "bot.factory.cause",
        "bot.factory.outcome",
        "bot.factory.run",
        "bot.factory.turns",
        "bot.id",
        "bot.latency_ms",
        "bot.repository",
        "bot.step.name",
        "bot.task_key",
        "bot.version",
        "error.type",
        "gen_ai.operation.name",
        "gen_ai.provider.name",
        "gen_ai.request.model",
        "langfuse.observation.cost_details",
        "langfuse.observation.type",
        "langfuse.trace.name",
        "langfuse.version",
        "service.name",
        "service.version",
    ];
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    assert_eq!(keys, allowed);
}

/// 주소를 적지 않으면 표준 OTel 환경변수가 있어도 아무 곳에도 접속하지 않는다.
#[test]
fn without_an_address_nothing_is_sent() {
    let receiving = Receiving::new(&[]);
    let p = Project::new("");
    finished(&p.journal(), "T-1", 1_000, "published", "", 5);
    let url = receiving.url();
    let names = [
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        "LANGFUSE_BASE_URL",
        "http_proxy",
        "https_proxy",
    ];
    let env = names.map(|name| (name, url.as_str()));
    let said = run(&p.0, env!("CARGO_BIN_EXE_factory"), &["trace"], &env);
    assert_eq!(said.code, 0, "{said:?}");
    assert_eq!(said.out, "trace.url이 없어 보내지 않았습니다\n");
    assert_eq!(receiving.count(), 0);
    assert!(!p.sent().exists());
}

/// 수신기가 죽어 있어도 일감은 올라가고, 보내지 못한 것은 `trace`만의 오류다.
#[test]
fn a_dead_receiver_does_not_fail_a_run() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = closed.local_addr().unwrap();
    drop(closed);
    let p = Project::new(&format!("trace: {{url: 'http://{addr}/v1/traces'}}"));
    // 저널이 아직 없으면 만들지 않는다
    assert_eq!(p.factory(&["trace"]).out, "보냄\t0\t남음\t0\n");
    assert!(!p.path().exists());

    let said = p.factory(&["run", "-exit-code", "T-1"]);
    assert_eq!(said.code, 0, "{said:?}");
    let said = p.factory(&["trace"]);
    assert_eq!(
        (said.code, said.out.as_str()),
        (1, "보냄\t0\t남음\t1\n"),
        "{said:?}"
    );
    assert!(
        said.err.contains("실행 1을 보내지 못했습니다"),
        "{}",
        said.err
    );
    assert!(!p.sent().exists());

    let receiving = Receiving::new(&[]);
    p.configure(&to(&receiving));
    assert_eq!(p.factory(&["trace"]).out, "보냄\t1\t남음\t0\n");
    let names: BTreeSet<String> = receiving.spans().into_iter().map(|s| s.name).collect();
    for name in ["bot.run software-factory", "attempt 1", "agent", "verify"] {
        assert!(names.contains(name), "{name}: {names:?}");
    }
}

/// 중간에 거절당하면 거기서 멈추고 다음에 그 실행부터 보낸다. 일부만 받은 것, 다른 곳으로 가라는 답도 받은 것이 아니다.
#[test]
fn a_refused_run_is_sent_again() {
    let elsewhere = Receiving::new(&[]);
    let location = format!("Location: {}\r\n", elsewhere.url());
    let partial = r#"{"partialSuccess":{"rejectedSpans":"2","errorMessage":"심은 글"}}"#;
    let receiving = Receiving::new(&[
        (200, String::new(), ""),
        (503, String::new(), "잠시 뒤에"),
        (200, String::new(), partial),
        (307, location, ""),
        (
            200,
            String::new(),
            r#"{"partialSuccess":{"rejectedSpans":"0"}}"#,
        ),
    ]);
    let p = Project::new(&to(&receiving));
    let j = p.journal();
    for n in 1..=3 {
        finished(&j, &format!("T-{n}"), n * 1_000, "published", "", 5);
    }
    for (out, why) in [
        ("보냄\t1\t남음\t2\n", "503"),
        ("보냄\t0\t남음\t2\n", "span 일부를 거절함"),
        ("보냄\t0\t남음\t2\n", "307"),
    ] {
        let said = p.factory(&["trace"]);
        assert_eq!((said.code, said.out.as_str()), (1, out), "{said:?}");
        assert!(said.err.contains(why), "{said:?}");
        assert!(!said.err.contains("심은 글"), "{said:?}");
    }
    assert_eq!(p.factory(&["trace"]).out, "보냄\t2\t남음\t0\n");
    assert_eq!(receiving.runs(), ["1", "2", "2", "2", "2", "3"]);
    assert_eq!(elsewhere.count(), 0, "적지 않은 주소로 본문이 감");
}

/// `-C`는 주소를 적은 프로젝트만 보내고, 자리는 프로젝트마다 따로다.
#[test]
fn each_project_keeps_its_own_cursor() {
    let receiving = Receiving::new(&[]);
    let p = Project::new("");
    for (name, trace) in [
        ("one", to(&receiving)),
        ("two", to(&receiving)),
        ("off", String::new()),
    ] {
        let at = p.0.join("projects").join(name);
        p.configure(&trace);
        write(
            &at.join("factory.yaml"),
            &fs::read_to_string(p.0.join("factory.yaml")).unwrap(),
        );
        fs::create_dir(at.join(".factory")).unwrap();
        let j = CoreJournal::create(&at.join(".factory/journal.db")).unwrap();
        finished(&j, name, 1_000, "published", "", 5);
    }
    for _ in 0..2 {
        let said = p.factory(&["-C", "projects", "trace"]);
        assert_eq!(said.code, 0, "{said:?}");
        let spans = receiving.spans();
        let tasks = spans.iter().filter_map(|s| s.attrs.get("bot.task_key"));
        let tasks: BTreeSet<&str> = tasks.map(String::as_str).collect();
        assert_eq!(tasks, BTreeSet::from(["one", "two"]));
        assert_eq!(receiving.count(), 2);
    }
}

/// 저널은 읽기만 한다. Go가 쓰는 저널도 보낸다.
#[test]
fn the_journal_is_only_read() {
    let receiving = Receiving::new(&[]);
    let p = Project::new(&to(&receiving));
    fs::create_dir_all(p.state()).unwrap();
    let db = Connection::open(p.path()).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch(include_str!("../../../testdata/journal/go-schema.sql"))
        .unwrap();
    db.execute_batch("INSERT INTO runs (id, task_id, title, started_at, ended_at, outcome) VALUES (1, 'T-1', '하나', 1, 2, 'published')")
        .unwrap();
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(db);
    let before = fs::read(p.path()).unwrap();
    assert_eq!(p.factory(&["trace"]).out, "보냄\t1\t남음\t0\n");
    assert_eq!(fs::read(p.path()).unwrap(), before);
}

// --- 자리와 모양 ---

fn mark(id: i64, started_at: i64, ended: bool) -> RunMark {
    RunMark {
        id,
        started_at,
        ended,
    }
}

#[test]
fn the_cursor_keeps_what_was_not_sent() {
    let marks = [
        mark(1, 10, true),
        mark(2, 20, false),
        mark(3, 30, true),
        mark(4, 40, true),
    ];
    let first = Cursor::default();
    let pending = first.pending(&marks);
    assert_eq!(pending, [1, 3, 4]);
    let third = first.after(1, &pending, &marks).after(3, &pending, &marks);
    assert_eq!((third.through, third.started_at), (3, 30));
    assert_eq!(third.open, [2]);
    assert_eq!(third.pending(&marks), [4]);

    // 2와 그 앞의 밀린 실행이 함께 남아 있을 때 하나만 보내고 끊겨도 나머지를 잊지 않는다
    let at = Cursor {
        through: 4,
        started_at: 40,
        open: vec![1, 2],
    };
    let marks = marks.map(|m| mark(m.id, m.started_at, true));
    let pending = at.pending(&marks);
    assert_eq!(pending, [1, 2]);
    let at = at.after(1, &pending, &marks);
    assert_eq!((at.through, at.open.as_slice()), (4, &[2][..]));

    // 상태 폴더의 저널을 새로 만들면 번호가 처음부터 다시 나온다
    let new = [mark(1, 90, true), mark(2, 91, false)];
    assert_eq!(at.pending(&new), [1]);
    let at = at.after(1, &[1], &new);
    assert_eq!(
        (at.through, at.started_at, at.open.len()),
        (1, 90, 0),
        "{at:?}"
    );
    let grown = [
        mark(1, 90, true),
        mark(2, 91, true),
        mark(3, 92, true),
        mark(4, 93, true),
    ];
    assert_eq!(at.pending(&grown), [2, 3, 4]);
}

/// id와 이름은 bot-record `otelrecord`에 같은 실행을 넣어 얻은 것이다(`Options.StableIDs`).
#[test]
fn ids_and_names_match_otelrecord() {
    let start = 1_798_000_000_123;
    let step = |name: &str, at: i64, model: &str, cost_micros| TracedStep {
        attempt: 1,
        name: name.into(),
        ok: true,
        started_at: start + at,
        ended_at: start + at + 1_000,
        cost_micros,
        turns: 0,
        model: model.into(),
    };
    let run = TracedRun {
        id: 1,
        task_id: "R-1".into(),
        started_at: start,
        ended_at: start + 60_000,
        outcome: "failed".into(),
        cause: "error".into(),
        factory_version: "rs-abc".into(),
        steps: vec![
            step("setup", 877, "", 0),
            step("agent", 2_877, "claude-x", 554_232),
        ],
    };
    let mut from = Source {
        project: "하나",
        repository: "example-org/example-repo",
        environment: "",
        exporter: "rs-new",
    };
    let masker = Masker::new(&Secrets::default());
    let body = request(&run, &from, &masker);
    let got = spans(&body);
    let ids: Vec<_> = got
        .iter()
        .filter(|s| !s.name.starts_with("attempt"))
        .map(|s| (s.name.as_str(), s.id.as_str(), s.kind))
        .collect();
    assert_eq!(
        ids,
        [
            ("bot.run software-factory", "bbc34d1c6bf241d5", 1),
            ("setup", "df2dba1c10bbcd30", 1),
            ("chat claude-x", "a2b3b8133d630d60", 3)
        ]
    );
    assert!(got
        .iter()
        .all(|s| s.trace == "657b95e82f2511c6cc44223a52a09109"));
    let (root, attempt) = (&got[0], &got[1]);
    assert_eq!(attempt.parent, root.id);
    assert!(got[2..].iter().all(|s| s.parent == attempt.id));
    assert_eq!(root.status["message"], "failure");
    // 비용은 단계에만 있다
    for s in &got[..2] {
        assert!(!s.attrs.keys().any(|k| k.contains("cost")), "{s:?}");
    }
    let cost = &got[3].attrs["langfuse.observation.cost_details"];
    assert_eq!(cost, r#"{"total":0.554232}"#);
    let times = &body["resourceSpans"][0]["scopeSpans"][0]["spans"][1];
    assert_eq!(times["startTimeUnixNano"], "1798000001000000000");
    assert_eq!(times["endTimeUnixNano"], "1798000004000000000");

    // 저장소를 모르면 폴더 이름으로 가르고 이름은 보내지 않는다
    from.repository = "";
    let one = spans(&request(&run, &from, &masker));
    from.project = "둘";
    let other = spans(&request(&run, &from, &masker));
    assert_ne!(one[0].trace, other[0].trace);
    assert!(!one[0].attrs.contains_key("bot.repository"));
}

#[test]
fn providers_come_from_the_model_name() {
    let from = Source {
        project: "p",
        repository: "",
        environment: "",
        exporter: "rs-new",
    };
    for (model, provider) in [
        ("claude-example-1", "anthropic"),
        ("gpt-example", "openai"),
        ("codex-example", "openai"),
        ("o9-example", "openai"),
        ("opus", "unknown"),
    ] {
        let step = TracedStep {
            name: "agent".into(),
            model: model.into(),
            ..TracedStep::default()
        };
        let run = TracedRun {
            steps: vec![step],
            ..TracedRun::default()
        };
        let got = spans(&request(&run, &from, &Masker::new(&Secrets::default())));
        assert_eq!(got[1].attrs["gen_ai.provider.name"], provider, "{model}");
    }
}

// --- 설정 ---

#[test]
fn addresses_that_could_leak_are_refused() {
    for (url, why) in [
        ("http://traces.example.com/v1/traces", "평문 http"),
        ("http://127.0.0.1.example.com/v1/traces", "평문 http"),
        ("https://user:pw@traces.example.com/v1/traces", "비밀번호"),
        ("https://traces.example.com", "경로"),
        ("file:///v1/traces", "http나 https"),
        ("traces", "읽지 못했습니다"),
    ] {
        let e = Receiver::new(url, None).err().unwrap().to_string();
        assert!(e.contains(why) && !e.contains("example"), "{url}: {e}");
    }
    for url in [
        "https://traces.example.com/v1/traces",
        "http://localhost:4318/v1/traces",
        "http://[::1]:4318/v1/traces",
    ] {
        assert!(Receiver::new(url, None).is_ok(), "{url}");
    }
}

#[test]
fn trace_settings_are_checked() {
    let config = |text: &str| ProjectConfig::parse("factory.yaml", text).unwrap();
    let env: Env = KEYS
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    for (trace, why) in [
        ("{public_key_env: TRACE_PUBLIC}", "둘 다"),
        (
            "{public_key_env: TRACE_PUBLIC, secret_key_env: NOPE}",
            "NOPE가 비어",
        ),
        ("{environment: Production}", "trace.environment"),
        ("{environment: langfuse-dev}", "trace.environment"),
    ] {
        let e = config(&format!("trace: {trace}")).trace.checked(&env);
        let e = e.unwrap_err().to_string();
        assert!(e.contains(why), "{trace}: {e}");
    }
    let good = config(
        "trace: {public_key_env: TRACE_PUBLIC, secret_key_env: TRACE_SECRET, environment: local}",
    );
    assert!(good.trace.checked(&env).is_ok());
    // 키는 다른 비밀값처럼 가리고 자식 프로세스에서 지운다
    for (name, _) in KEYS {
        assert!(good.secret_names().contains(&name.to_string()));
    }
}

/// 보낼 곳을 적어도 재생의 정체가 바뀌지 않고, 재생용 설정에는 남지 않는다.
#[test]
fn replay_ignores_the_address() {
    use factory::judge::replay::{config_map, identity_of, project_config};
    let (plain, on) = ("agent: {command: [a]}\n", "trace: {url: 'https://x/v1'}\n");
    let on = config_map(&format!("{plain}{on}")).unwrap();
    let id = |map| identity_of(map, &[], &[]).unwrap();
    assert_eq!(id(config_map(plain).unwrap()), id(on.clone()));
    assert!(!project_config(on, "origin", "").contains("trace"));
}

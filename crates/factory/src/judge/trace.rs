//! 끝난 실행을 OTLP/HTTP JSON으로 바꾸고, 어느 실행을 보낼지 정한다.
//!
//! 밖으로 나가는 값은 여기서 적는 것뿐이다. 이름은 bot-record의 `otelrecord`와 `docs/sf-journal-mapping.md`를 따르고,
//! 저널에만 있는 값은 `bot.factory.`로 시작한다. 목록은 `SPEC.md` §3 「끝난 실행 보내기」에 있다.

use std::collections::BTreeMap;

use journal::{RunMark, TracedRun, TracedStep};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::outgoing::Masker;
use crate::core::{Cause, Outcome};

/// 봇 이름이자 trace 이름이다.
const BOT: &str = "software-factory";
/// 이보다 긴 모델 이름은 보내지 않는다.
const MAX_MODEL: usize = 200;

/// OTLP의 span 종류와 상태다.
const INTERNAL: i64 = 1;
const CLIENT: i64 = 3;
const ERROR: i64 = 2;

/// 실행을 보내는 프로젝트다.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    /// 프로젝트 폴더의 이름. 저장소를 모를 때 id를 가르는 데만 쓰고 보내지 않는다
    pub project: &'a str,
    /// `소유자/이름`. 모르면 빈 값
    pub repository: &'a str,
    /// Langfuse의 환경 이름. 비면 보내지 않는다
    pub environment: &'a str,
    /// 보내는 바이너리의 버전
    pub exporter: &'a str,
}

/// 어디까지 보냈는지. `through`까지 보냈고 그 가운데 `open`은 아직 보내지 않았다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub through: i64,
    /// `through` 실행의 시작 시각. 저널이 새로 만들어졌는지 이것으로 안다
    pub started_at: i64,
    /// 번호가 `through`보다 작은데 보내지 않은 실행. 이어 가는 실행은 뒤의 실행보다 늦게 끝날 수 있다
    pub open: Vec<i64>,
}

impl Cursor {
    /// 보낼 실행의 번호다. 작은 것부터다. 저널이 그때의 것이 아니면 처음부터 보낸다.
    pub fn pending(&self, marks: &[RunMark]) -> Vec<i64> {
        let same = |m: &RunMark| (m.id, m.started_at) == (self.through, self.started_at);
        let known = marks.iter().any(same);
        let sent = |m: &RunMark| known && m.id <= self.through && !self.open.contains(&m.id);
        let left = marks.iter().filter(|m| m.ended && !sent(m));
        left.map(|m| m.id).collect()
    }

    /// `pending`을 차례로 보내다가 `sent`까지 보낸 뒤의 자리다.
    pub fn after(&self, sent: i64, pending: &[i64], marks: &[RunMark]) -> Cursor {
        let same = |m: &&RunMark| (m.id, m.started_at) == (self.through, self.started_at);
        let known = marks.iter().find(same).map_or(0, |m| m.id);
        let through = known.max(sent);
        let at = marks.iter().find(|m| m.id == through);
        let left = |m: &&RunMark| !m.ended || (m.id > sent && pending.contains(&m.id));
        Cursor {
            through,
            started_at: at.map_or(0, |m| m.started_at),
            open: marks
                .iter()
                .take_while(|m| m.id <= through)
                .filter(left)
                .map(|m| m.id)
                .collect(),
        }
    }
}

/// 실행 하나의 요청 본문이다. 실행이 루트 span, 시도가 그 아래, 단계가 시도 아래다.
pub fn request(run: &TracedRun, from: &Source, masker: &Masker) -> Value {
    let text = |s: &str| masker.text(s).as_str().to_string();
    let version = match run.factory_version.as_str() {
        "" => "unknown".to_string(),
        version => text(version),
    };
    let ids = Ids::of(run, from);
    let span = |id: String, parent: &str, name: String, kind, times: (i64, i64), attrs| {
        let mut attrs: Vec<Value> = attrs;
        attrs.push(string("langfuse.version", &version));
        let (start, end) = (times.0, times.1.max(times.0));
        let mut span = json!({
            "traceId": ids.trace(),
            "spanId": id,
            "name": name,
            "kind": kind,
            "startTimeUnixNano": nanos(start).to_string(),
            "endTimeUnixNano": nanos(end).to_string(),
            "attributes": attrs,
        });
        if !parent.is_empty() {
            span["parentSpanId"] = parent.into();
        }
        span
    };

    let root = ids.span(0);
    let status = execution_status(&run.outcome, &run.cause);
    let mut attrs = vec![
        string("langfuse.trace.name", BOT),
        string("langfuse.observation.type", "agent"),
        string("bot.id", BOT),
        string("bot.version", &version),
        string("bot.task_key", &text(&run.task_id)),
        string("bot.data_scope", "internal"),
        int("bot.latency_ms", (run.ended_at - run.started_at).max(0)),
        int("bot.factory.run", run.id),
    ];
    let repository = text(from.repository);
    let outcome = known(Outcome::ALL.iter().map(|o| o.as_str()), &run.outcome);
    let cause = known(Cause::ALL.iter().map(|c| c.as_str()), &run.cause);
    let named = [
        ("bot.repository", repository.as_str()),
        ("bot.execution_status", status),
        ("bot.factory.outcome", outcome),
        ("bot.factory.cause", cause),
    ];
    let named = named.iter().filter(|(_, value)| !value.is_empty());
    attrs.extend(named.map(|(key, value)| string(key, value)));
    let failed = matches!(status, "failure" | "timeout");
    if failed {
        attrs.push(string("error.type", status));
    }
    let times = (run.started_at, run.ended_at);
    let mut first = span(
        root.clone(),
        "",
        format!("bot.run {BOT}"),
        INTERNAL,
        times,
        attrs,
    );
    if failed {
        first["status"] = json!({"code": ERROR, "message": status});
    }
    let mut spans = vec![first];

    // 시도 0은 첫 시도 전의 준비라 루트에 바로 붙는다
    let mut attempts: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
    for s in run.steps.iter().filter(|s| s.attempt > 0) {
        let t = attempts
            .entry(s.attempt)
            .or_insert((s.started_at, s.ended_at));
        *t = (t.0.min(s.started_at), t.1.max(s.ended_at));
    }
    for (n, times) in &attempts {
        let attrs = vec![
            string("langfuse.observation.type", "span"),
            int("bot.attempt", *n),
        ];
        let name = format!("attempt {n}");
        spans.push(span(ids.attempt(*n), &root, name, INTERNAL, *times, attrs));
    }
    for (i, s) in run.steps.iter().enumerate() {
        let parent = match s.attempt {
            n if n > 0 => ids.attempt(n),
            _ => root.clone(),
        };
        let (name, kind, attrs) = step(s, &text(&s.model));
        let times = (s.started_at, s.ended_at);
        spans.push(span(ids.span(i + 1), &parent, name, kind, times, attrs));
    }

    let mut resource = vec![
        string("service.name", BOT),
        string("service.version", from.exporter),
    ];
    if !from.environment.is_empty() {
        resource.push(string("langfuse.environment", &text(from.environment)));
    }
    json!({"resourceSpans": [{
        "resource": {"attributes": resource},
        "scopeSpans": [{"scope": {"name": BOT}, "spans": spans}],
    }]})
}

/// 단계 span의 이름, 종류, 속성이다. 비용은 단계에만 적는다. 실행에도 적으면 Langfuse가 두 번 더한다.
fn step(s: &TracedStep, model: &str) -> (String, i64, Vec<Value>) {
    let name = known(STEPS.iter().copied(), &s.name);
    let name = if name.is_empty() { "unknown" } else { name };
    let done = if s.ok { "success" } else { "failure" };
    let mut attrs = vec![
        string("bot.step.name", name),
        string("bot.execution_status", done),
        int("bot.attempt", s.attempt),
    ];
    if s.turns > 0 {
        attrs.push(int("bot.factory.turns", s.turns));
    }
    // 저널의 0은 모르는 비용이다
    if s.cost_micros > 0 {
        let usd = s.cost_micros as f64 / 1e6;
        attrs.push(json!({"key": "bot.cost_usd", "value": {"doubleValue": usd}}));
        let details = json!({"total": usd}).to_string();
        attrs.push(string("langfuse.observation.cost_details", &details));
    }
    if !model_name(model) {
        attrs.push(string("langfuse.observation.type", "span"));
        return (name.to_string(), INTERNAL, attrs);
    }
    attrs.extend([
        string("langfuse.observation.type", "generation"),
        string("gen_ai.operation.name", "chat"),
        string("gen_ai.provider.name", provider(model)),
        string("gen_ai.request.model", model),
    ]);
    (format!("chat {model}"), CLIENT, attrs)
}

/// 저널에 적히는 단계 이름이다. 여기 없는 이름은 `unknown`으로 보낸다.
const STEPS: &[&str] = &[
    journal::step::ACCEPT,
    journal::step::SPEC_CHECK,
    journal::step::SETUP,
    journal::step::BASELINE,
    journal::step::AGENT,
    journal::step::REQUIRE_TESTS,
    journal::step::VERIFY,
    journal::step::VERIFY_RERUN,
    journal::step::MUTANTS,
    journal::step::REVIEW,
    journal::step::REVIEW2,
    journal::step::KEYS,
    journal::step::REPRO,
    journal::step::TIMEOUT_VERIFY,
    journal::step::PUSH,
    journal::step::OPEN_CR,
    journal::step::COMMENT,
    journal::step::SET_REVIEW,
];

/// 아는 이름이면 그 이름, 아니면 빈 값이다. 이름 자리에 다른 글이 들어 있어도 밖으로 나가지 않는다.
fn known(mut names: impl Iterator<Item = &'static str>, name: &str) -> &'static str {
    names.find(|n| *n == name).unwrap_or_default()
}

/// 모델 이름으로 볼 수 있는 글인지다. 이 값은 에이전트 명령의 출력에서 온다.
fn model_name(s: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._:/@,-[]".contains(&b);
    !s.is_empty() && s.len() <= MAX_MODEL && s.bytes().all(plain)
}

fn provider(model: &str) -> &'static str {
    // OpenAI의 추론 모델 이름은 o 뒤에 숫자가 온다
    let numbered = model.strip_prefix('o');
    let numbered = numbered.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    if model.starts_with("claude") {
        "anthropic"
    } else if numbered || model.starts_with("gpt") || model.starts_with("codex") {
        "openai"
    } else {
        "unknown"
    }
}

/// 결과를 봇 공통의 상태로 바꾼다. 시간 상한은 `escalated`로 닫히므로 원인을 먼저 본다. 모르는 결과는 빈 값이다.
fn execution_status(outcome: &str, cause: &str) -> &'static str {
    let Some(outcome) = Outcome::ALL.iter().find(|o| o.as_str() == outcome) else {
        return "";
    };
    match outcome {
        Outcome::Published | Outcome::NoChange | Outcome::Skipped | Outcome::Waiting => "success",
        _ if cause == Cause::Timeout.as_str() => "timeout",
        Outcome::Failed | Outcome::Interrupted => "failure",
        Outcome::Blocked | Outcome::Escalated => "undecidable",
    }
}

/// 실행에서 정해지는 id다. 같은 실행을 다시 보내면 같다. bot-record `otelrecord`의 `StableTraceID`와 같은 규칙이라
/// 그쪽 변환기로 보낸 실행과도 겹친다.
struct Ids([u8; 32]);

impl Ids {
    fn of(run: &TracedRun, from: &Source) -> Ids {
        // 저장소가 없는 프로젝트끼리는 일감 번호가 같을 수 있어 폴더 이름으로 가른다
        let place = match from.repository {
            "" => from.project,
            repository => repository,
        };
        let started = nanos(run.started_at).to_string();
        let parts = [BOT, place, &run.task_id, "", &started];
        Ids(Sha256::digest(parts.join("\0")).into())
    }

    fn trace(&self) -> String {
        hex(&self.0[..16])
    }

    /// `n`번째 단계. 0은 실행이다.
    fn span(&self, n: usize) -> String {
        let mut raw = self.0.to_vec();
        raw.extend((n as u64).to_be_bytes());
        hex(&Sha256::digest(raw)[..8])
    }

    fn attempt(&self, n: i64) -> String {
        let mut raw = self.0.to_vec();
        raw.extend(format!("attempt {n}").bytes());
        hex(&Sha256::digest(raw)[..8])
    }
}

fn hex(raw: &[u8]) -> String {
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

fn nanos(millis: i64) -> i128 {
    i128::from(millis) * 1_000_000
}

fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

/// OTLP JSON은 64비트 정수를 글로 적는다.
fn int(key: &str, value: i64) -> Value {
    json!({"key": key, "value": {"intValue": value.to_string()}})
}

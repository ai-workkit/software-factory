//! 현황 페이지의 HTML. 파일 하나로 열리고 스크립트와 바깥 주소가 없다.
//!
//! 저널과 계획의 글은 바깥에서 온 것이라 모두 [`Page::text`]를 거쳐 가리고 이스케이프한 뒤에 넣는다.

use std::collections::{BTreeMap, BTreeSet};

use gocompat::gofmt::duration;
use jiff::{Timestamp, Zoned};
use journal::{step, RunRow, StepRow, TaskState};

use crate::io::page::MARK;
use crate::judge::outgoing::Masker;
use crate::judge::plan::age;
use crate::judge::planned::{Progress, Standing};
use crate::judge::taskplan::{Plan, PlannedTask};

const CSS: &str = include_str!("page.css");
/// 이스케이프에 빠뜨린 것이 있어도 스크립트가 돌거나 바깥을 부르지 못하게 한다.
const POLICY: &str =
    "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";
const NONE: &str = "기록 없음";
/// 사유 하나에서 보일 글자 수다. 전체는 저널에 있다.
const DETAIL_MAX: usize = 4000;
/// 에이전트를 부르는 단계다. 모델과 비용이 비었으면 모르는 것이다.
const AGENT_STEPS: [&str; 5] = [
    step::AGENT,
    step::REVIEW,
    step::REVIEW2,
    step::KEYS,
    step::SPEC_CHECK,
];

/// 상태와 그 class, 이름이다. 보이는 차례다.
const STATES: [(TaskState, &str, &str); 6] = [
    (TaskState::Blocked, "blocked", "사람 차례"),
    (TaskState::Waiting, "waiting", "검토 대기"),
    (TaskState::Running, "running", "도는 중"),
    (TaskState::Merged, "merged", "병합"),
    (TaskState::Closed, "closed", "병합 없이 닫힘"),
    (TaskState::Other, "other", "그 밖"),
];

/// 계획 하나와 그 일감마다의 지금이다.
pub(super) struct PlanNow {
    pub(super) plan: Plan,
    /// `plan`에 적힌 차례다
    pub(super) standings: Vec<Standing>,
    /// 셈에 빠진 것이 있으면 그 까닭
    pub(super) note: &'static str,
}

/// 프로젝트 하나다.
pub(super) struct Section {
    pub(super) name: String,
    /// 계획을 주었으면 그 집계나, 셈하지 못한 까닭
    pub(super) plan: Option<Result<PlanNow, String>>,
    /// 열린 차례의 실행이나, 읽지 못한 까닭
    pub(super) runs: Result<Vec<RunRow>, String>,
}

pub(super) fn render(sections: &[Section], now: &Zoned, masker: &Masker) -> String {
    let page = Page { now, masker };
    let body: String = sections.iter().map(|s| page.section(s)).collect();
    let made = now.strftime("%Y-%m-%d %H:%M (UTC%:z)");
    let read = match sections.iter().any(|s| s.plan.is_some()) {
        true => "저널과 계획, 일감 창구, base의 계약 파일을",
        false => "저널을",
    };
    format!(
        "{MARK}<html lang=\"ko\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>팩토리 현황</title>\n<style>\n{CSS}</style>\n</head>\n<body>\n\
         <header><h1>팩토리 현황</h1><p class=\"dim\">{made}에 {read} 읽어 만듦. 그 뒤의 일은 없음</p></header>\n\
         <main>\n{body}</main>\n\
         <footer><p>상태는 일감마다 가장 나중 실행으로 정함. 이슈나 PR을 사람이 닫았어도 저널이 모르면 그대로임.</p>\
         <p>「{NONE}」은 저널에 값이 없는 것이고, –는 에이전트를 부르지 않는 단계임.</p></footer>\n\
         </body>\n</html>\n"
    )
}

/// 일감 하나의 실행이다. 열린 차례이고 비어 있지 않다.
struct TaskRuns<'a> {
    runs: Vec<&'a RunRow>,
    last: &'a RunRow,
}

/// 가장 나중 실행이 늦게 열린 일감이 먼저다.
fn tasks(runs: &[RunRow]) -> Vec<TaskRuns<'_>> {
    let mut found: BTreeMap<&str, TaskRuns> = BTreeMap::new();
    for run in runs {
        let task = found.entry(&run.task_id).or_insert(TaskRuns {
            runs: Vec::new(),
            last: run,
        });
        task.runs.push(run);
        task.last = run;
    }
    let mut tasks: Vec<_> = found.into_values().collect();
    tasks.sort_by_key(|t| std::cmp::Reverse(t.last.id));
    tasks
}

struct Page<'a> {
    now: &'a Zoned,
    masker: &'a Masker,
}

impl Page<'_> {
    /// 이스케이프하면 비밀값의 글자가 달라지므로 먼저 가린다.
    fn text(&self, s: &str) -> String {
        escape(self.masker.text(s).as_str())
    }

    /// 빈 글은 「기록 없음」이다.
    fn known(&self, s: &str) -> String {
        match s {
            "" => NONE.into(),
            s => format!("<span class=\"t\">{}</span>", self.text(s)),
        }
    }

    fn section(&self, s: &Section) -> String {
        let name = self.text(&s.name);
        let plan = s.plan.as_ref().map_or(String::new(), |p| self.plan(p));
        let body = match &s.runs {
            Err(why) => format!("<p class=\"reason\">{}</p>\n", self.text(why)),
            Ok(runs) if runs.is_empty() => {
                "<p class=\"reason\">저널에 실행이 하나도 없음</p>\n".into()
            }
            Ok(runs) => self.groups(&tasks(runs)),
        };
        format!("<section>\n<h2 class=\"t\">{name}</h2>\n{plan}{body}</section>\n")
    }

    fn plan(&self, now: &Result<PlanNow, String>) -> String {
        let PlanNow {
            plan,
            standings,
            note,
        } = match now {
            Err(why) => {
                let why = self.text(why);
                return format!(
                    "<h3>계획</h3>\n<p class=\"reason\">{why}</p>\n<h3>저널의 일감</h3>\n"
                );
            }
            Ok(now) => now,
        };
        let count = |p: Progress| {
            let stages = standings.iter().map(|s| Progress::of(s.stage));
            stages.filter(|found| *found == p).count()
        };
        let changed = standings.iter().filter(|s| !s.changed.is_empty()).count();
        let counts = [("전체", standings.len())]
            .into_iter()
            .chain(Progress::ALL.map(|p| (p.name(), count(p))))
            .chain([("계약이 바뀜", changed)]);
        let counts: String = counts
            .map(|(name, n)| format!("<div><dt>{name}</dt><dd>{n}</dd></div>"))
            .collect();
        let note = match *note {
            "" => String::new(),
            note => format!("<p class=\"reason\">{note}</p>\n"),
        };
        let rows = plan.tasks.iter().zip(standings);
        let rows: String = rows.map(|(task, now)| self.planned(task, now)).collect();
        format!(
            "<h3>계획 {}</h3>\n{note}<dl class=\"counts\">{counts}</dl>\n\
             <p class=\"dim\">진행 중은 도는 중과 검토 대기, 막힘은 사람 차례, 대기는 그 앞의 자리임. 계약이 바뀐 일감은 사람이 다시 봐야 함</p>\n\
             <div class=\"scroll\"><table>\n<thead><tr><th>일감</th><th>제목</th><th>자리</th><th>바뀐 계약</th>\
             <th>선행 일감</th><th>에이전트</th><th>창구의 일감</th><th>마지막 실행</th><th>계획과 다름</th></tr></thead>\n\
             <tbody>\n{rows}</tbody>\n</table></div>\n<h3>저널의 일감</h3>\n",
            self.known(plan.id.as_deref().unwrap_or_default()),
        )
    }

    fn planned(&self, task: &PlannedTask, now: &Standing) -> String {
        let stage = match Progress::of(now.stage) {
            Progress::Stuck => format!("<span class=\"fail\">{}</span>", now.stage.name()),
            _ => now.stage.name().into(),
        };
        let before = task.blocked_by.iter().map(|id| {
            let left = if now.waits.contains(id) {
                " (끝나지 않음)"
            } else {
                ""
            };
            self.known(id) + left
        });
        let listed = |list: Vec<String>| match list.is_empty() {
            true => "없음".into(),
            false => list.join(", "),
        };
        let known = |s: &String| self.known(s);
        let there = now.task.as_ref().map(|t| match t.url.starts_with("http") {
            true => format!("{} {}", self.known(&t.id), self.link(&t.url)),
            false => self.known(&t.id),
        });
        let run = now.run.as_ref().map(|r| self.outcome(&r.outcome, &r.cause));
        let cells = [
            self.known(&task.id),
            self.known(&task.title),
            stage,
            listed(now.changed.iter().map(known).collect()),
            listed(before.collect()),
            task.agent.as_ref().map_or("기본".into(), known),
            there.unwrap_or("없음".into()),
            run.unwrap_or(NONE.into()),
            listed(now.differs.iter().map(|k| k.to_string()).collect()),
        ];
        format!("<tr><td>{}</td></tr>\n", cells.join("</td><td>"))
    }

    fn groups(&self, tasks: &[TaskRuns]) -> String {
        let (mut counts, mut groups) = (String::new(), String::new());
        for (state, class, label) in STATES {
            let found: Vec<_> = tasks.iter().filter(|t| t.last.state() == state).collect();
            let n = found.len();
            counts += &format!("<div><dt>{label}</dt><dd>{n}</dd></div>");
            if n == 0 {
                continue;
            }
            let cards: String = found.iter().map(|t| self.task(t)).collect();
            // 더 볼 일이 없는 일감은 접어 둔다
            groups += &match state {
                TaskState::Blocked | TaskState::Waiting | TaskState::Running => format!(
                    "<div class=\"group {class}\">\n<h3>{label} {n}</h3>\n{cards}</div>\n"
                ),
                TaskState::Merged | TaskState::Closed | TaskState::Other => format!(
                    "<details class=\"group {class}\">\n<summary>{label} {n}</summary>\n{cards}</details>\n"
                ),
            };
        }
        format!("<dl class=\"counts\">{counts}</dl>\n{groups}")
    }

    fn task(&self, t: &TaskRuns) -> String {
        let last = t.last;
        let (id, title) = (self.text(&last.task_id), self.text(&last.title));
        let verify = last.steps.iter().rev().find(|s| s.name == step::VERIFY);
        let steps = || t.runs.iter().flat_map(|r| &r.steps);
        let url = t.runs.iter().rev().find(|r| !r.url.is_empty());
        let facts = [
            ("결과", self.outcome(&last.outcome, &last.cause)),
            ("때", self.when(last)),
            ("시도", attempts(last)),
            ("검증", verify.map_or(NONE.into(), |s| passed(s.ok).into())),
            ("모델", self.models(steps())),
            ("비용", cost(t.runs.iter().map(|r| spent(r)).sum())),
            ("검토 요청", self.link(url.map_or("", |r| &r.url))),
        ];
        let why = match last.state() {
            TaskState::Blocked => self.detail(last),
            _ => String::new(),
        };
        // 사람 차례면 마지막 실행의 사유를 이미 위에 보였다
        let shown = |r: &RunRow| !why.is_empty() && r.id == last.id;
        let runs = t.runs.iter().rev().map(|r| self.run(r, shown(r)));
        let runs: String = runs.collect();
        format!(
            "<article>\n<h4><span class=\"t\">{id}</span> <span class=\"t\">{title}</span></h4>\n\
             {}{why}<details><summary>실행 {}번</summary>\n{runs}</details>\n</article>\n",
            list(&facts),
            t.runs.len()
        )
    }

    /// 사람 차례인데 원인이 없으면 없다고 적는다.
    fn outcome(&self, outcome: &str, cause: &str) -> String {
        let shown = match outcome {
            "" => "끝나지 않음".into(),
            outcome => self.known(outcome),
        };
        match (cause, TaskState::of(outcome, "")) {
            ("", TaskState::Blocked) => format!("{shown}, 원인 {NONE}"),
            ("", _) => shown,
            (cause, _) => format!("{shown}, 원인 {}", self.known(cause)),
        }
    }

    fn when(&self, r: &RunRow) -> String {
        match (r.outcome.as_str(), r.ended_at) {
            ("", _) => format!("{} 시작", self.at(r.started_at)),
            (_, Some(at)) => format!("{} 끝남", self.at(at)),
            (_, None) => format!("{} 시작, 끝난 때 {NONE}", self.at(r.started_at)),
        }
    }

    /// 이 컴퓨터 시간대의 때와 지금까지 지난 시간이다.
    fn at(&self, millis: i64) -> String {
        let at = Timestamp::from_millisecond(millis).ok();
        let Some(at) = at.filter(|_| millis > 0) else {
            return NONE.into();
        };
        let local = at.to_zoned(self.now.time_zone().clone());
        let ago = age(at, self.now.timestamp());
        format!("{} ({ago} 전)", local.strftime("%Y-%m-%d %H:%M"))
    }

    fn models<'s>(&self, steps: impl Iterator<Item = &'s StepRow>) -> String {
        let names = steps.map(|s| s.model.as_str()).filter(|m| !m.is_empty());
        let names: BTreeSet<&str> = names.collect();
        self.known(&names.into_iter().collect::<Vec<_>>().join(", "))
    }

    /// `http`와 `https`만 링크다. 로컬 기록의 경로나 다른 꼴은 글로만 보인다.
    fn link(&self, url: &str) -> String {
        let masked = self.masker.text(url);
        let lower = masked.as_str().to_ascii_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return self.known(url);
        }
        let url = escape(masked.as_str());
        format!("<a class=\"t\" href=\"{url}\" rel=\"noopener noreferrer\">{url}</a>")
    }

    fn detail(&self, r: &RunRow) -> String {
        if r.detail.is_empty() {
            return format!("<p>사유 {NONE}</p>\n");
        }
        let detail = self.masker.clip(&r.detail, DETAIL_MAX);
        format!("<pre class=\"t\">{}</pre>\n", escape(detail.as_str()))
    }

    /// `shown`이면 사유를 다시 적지 않는다.
    fn run(&self, r: &RunRow, shown: bool) -> String {
        let took = r
            .ended_at
            .map_or(NONE.into(), |end| took(r.started_at, end));
        let mut facts = vec![
            ("결과", self.outcome(&r.outcome, &r.cause)),
            ("걸린 시간", took),
            ("시도", attempts(r)),
            ("비용", cost(spent(r))),
            ("에이전트 버전", self.known(&r.agent_version)),
        ];
        if r.outcome == "published" {
            facts.push(("검토 요청", self.link(&r.url)));
            facts.push(("결말", self.known(&r.settled)));
        }
        let detail = match shown || r.detail.is_empty() {
            true => String::new(),
            false => self.detail(r),
        };
        let steps = match r.steps.as_slice() {
            [] => format!("<p>단계 {NONE}</p>\n"),
            steps => {
                let rows: String = steps.iter().map(|s| self.step(s)).collect();
                format!(
                    "<div class=\"scroll\"><table>\n<thead><tr><th>시도</th><th>단계</th><th>결과</th>\
                     <th>걸린 시간</th><th>모델</th><th>비용</th></tr></thead>\n<tbody>\n{rows}</tbody>\n</table></div>\n"
                )
            }
        };
        format!(
            "<h5>실행 {}, {} 시작</h5>\n{}{detail}{steps}",
            r.id,
            self.at(r.started_at),
            list(&facts)
        )
    }

    fn step(&self, s: &StepRow) -> String {
        let by_agent = AGENT_STEPS.contains(&s.name.as_str());
        let or_dash = |value: String| match by_agent || value != NONE {
            true => value,
            false => "–".into(),
        };
        format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            s.attempt,
            self.known(&s.name),
            passed(s.ok),
            took(s.started_at, s.ended_at),
            or_dash(self.known(&s.model)),
            or_dash(cost(s.cost_micros))
        )
    }
}

fn passed(ok: bool) -> &'static str {
    if ok {
        "통과"
    } else {
        "<span class=\"fail\">실패</span>"
    }
}

/// 이름과 값의 목록이다. 값은 이미 이스케이프한 것이다.
fn list(facts: &[(&str, String)]) -> String {
    let facts = facts.iter();
    let facts = facts.map(|(k, v)| format!("<div><dt>{k}</dt><dd>{v}</dd></div>"));
    format!("<dl class=\"facts\">{}</dl>\n", facts.collect::<String>())
}

/// 시도 수는 실행을 닫을 때 적힌다. 그 전에는 단계에 적힌 가장 큰 번호다.
fn attempts(r: &RunRow) -> String {
    if !r.outcome.is_empty() {
        return r.attempts.to_string();
    }
    let last = r.steps.iter().map(|s| s.attempt).max();
    last.map_or(NONE.into(), |n| n.to_string())
}

/// 실행의 비용은 닫을 때 적힌다. 그 전에는 단계의 합이다.
fn spent(r: &RunRow) -> i64 {
    match r.outcome.as_str() {
        "" => r.steps.iter().map(|s| s.cost_micros).sum(),
        _ => r.cost_micros,
    }
}

/// 0은 모르는 비용이다.
fn cost(micros: i64) -> String {
    match micros {
        0 => NONE.into(),
        1..10_000 => "$0.01 미만".into(),
        _ => format!("${:.2}", micros as f64 / 1e6),
    }
}

fn took(from: i64, to: i64) -> String {
    let seconds = to.saturating_sub(from) / 1000;
    duration(seconds.saturating_mul(1_000_000_000))
}

/// HTML의 글과 따옴표로 묶은 속성에 넣을 수 있게 바꾼다. 줄바꿈과 탭이 아닌 제어 문자는 U+FFFD로 바꾼다.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Status, Task};
    use crate::judge::outgoing::Secrets;
    use crate::judge::planned::{LastRun, Stage};

    const HOSTILE: &str = "\"'><script>alert(1)</script><img src=x onerror=y>\u{0}\u{202e}";

    fn masker(secret: &str) -> Masker {
        let secrets: Secrets = [("S".to_string(), secret.to_string())]
            .into_iter()
            .collect();
        Masker::new(&secrets)
    }

    fn now() -> Zoned {
        "2027-01-01T12:00:00+09:00[Asia/Seoul]".parse().unwrap()
    }

    fn page(runs: Result<Vec<RunRow>, String>, secret: &str) -> String {
        let section = Section {
            name: "앱".into(),
            plan: None,
            runs,
        };
        render(&[section], &now(), &masker(secret))
    }

    fn plan_page(plan: Result<PlanNow, String>, secret: &str) -> String {
        let section = Section {
            name: "앱".into(),
            plan: Some(plan),
            runs: Ok(Vec::new()),
        };
        render(&[section], &now(), &masker(secret))
    }

    /// 글이 드는 자리를 모두 `s`로 채운 계획이다. 검사를 지난 계획에는 들지 못하는 글도 넣는다.
    fn plan_of(s: &str) -> PlanNow {
        let task = PlannedTask {
            id: s.into(),
            title: s.into(),
            agent: Some(s.into()),
            blocked_by: vec![s.into(), "앞".into()],
            ..PlannedTask::default()
        };
        let there = Task {
            id: s.into(),
            title: s.into(),
            body: s.into(),
            status: Status::InProgress,
            priority: 3,
            milestone: s.into(),
            blocked_by: Vec::new(),
            url: format!("https://example.com/{s}"),
            author: s.into(),
            bug: false,
        };
        let now = Standing {
            id: s.into(),
            title: s.into(),
            stage: Stage::Handed,
            task: Some(there),
            waits: vec![s.into()],
            differs: vec!["title"],
            changed: vec![s.into()],
            run: Some(LastRun {
                task: s.into(),
                outcome: s.into(),
                cause: s.into(),
                url: s.into(),
            }),
        };
        PlanNow {
            plan: Plan {
                id: Some(s.into()),
                tasks: vec![task],
                ..Plan::default()
            },
            standings: vec![now],
            note: "",
        }
    }

    /// 글이 드는 열을 모두 `s`로 채운 실행들이다. 상태마다 하나다.
    fn runs_of(s: &str) -> Vec<RunRow> {
        let ends = [
            ("", ""),
            ("escalated", ""),
            ("published", ""),
            ("published", "merged"),
            ("published", "closed"),
            (s, s),
        ];
        let run = |(i, (outcome, settled)): (usize, (&str, &str))| RunRow {
            id: i as i64,
            task_id: format!("{i}{s}"),
            title: s.into(),
            outcome: outcome.into(),
            cause: s.into(),
            detail: s.into(),
            url: s.into(),
            settled: settled.into(),
            agent_version: s.into(),
            steps: vec![StepRow {
                name: s.into(),
                model: s.into(),
                ..StepRow::default()
            }],
            ..RunRow::default()
        };
        ends.into_iter().enumerate().map(run).collect()
    }

    /// 꺾쇠로 묶인 것들이다. 이스케이프가 빠지면 태그가 늘거나 달라진다.
    fn tags(html: &str) -> Vec<&str> {
        let parts = html.split('<').skip(1);
        parts.map(|p| p.split_once('>').unwrap().0).collect()
    }

    #[test]
    fn outside_text_never_becomes_markup() {
        let (plain, hostile) = (
            page(Ok(runs_of("x")), "없음-없음-없음"),
            page(Ok(runs_of(HOSTILE)), "없음-없음-없음"),
        );
        assert_eq!(tags(&hostile), tags(&plain));
        assert!(!hostile.contains('\0') && hostile.contains("&lt;script&gt;"));
        let why = page(Err(HOSTILE.into()), "없음-없음-없음");
        assert_eq!(tags(&why), tags(&page(Err("x".into()), "없음-없음-없음")));
        // 주소는 태그의 속성이라 글이 달라진다. 태그의 이름과 수만 견준다
        let names = |html: &str| -> Vec<String> {
            let tags = tags(html).into_iter().map(|t| t.split(' ').next());
            tags.map(|t| t.unwrap().into()).collect()
        };
        let [plain, hostile] = ["x", HOSTILE].map(|s| plan_page(Ok(plan_of(s)), "없음-없음-없음"));
        assert_eq!(names(&hostile), names(&plain));
        assert!(hostile.contains("href=\"https://example.com/&quot;&#39;&gt;"));
        let [plain, hostile] = ["x", HOSTILE].map(|s| plan_page(Err(s.into()), "없음-없음-없음"));
        assert_eq!(tags(&hostile), tags(&plain));
        assert!(!plan_page(Ok(plan_of("비밀&값")), "비밀&값").contains("값<"));
    }

    #[test]
    fn nothing_is_loaded_from_outside() {
        let html = page(Ok(runs_of("x")), "없음-없음-없음");
        for html in [&html, &plan_page(Ok(plan_of("x")), "없음-없음-없음")] {
            for name in ["script", "link ", "img", "iframe", "object", "form"] {
                assert!(!tags(html).iter().any(|t| t.starts_with(name)), "{name}");
            }
        }
        assert!(!CSS.contains("url(") && !CSS.contains("@import"));
        assert!(html.starts_with(MARK) && html.contains(POLICY));
    }

    #[test]
    fn only_web_addresses_are_links() {
        let now = now();
        let masker = masker("token&value");
        let page = Page {
            now: &now,
            masker: &masker,
        };
        for url in ["https://example.com/pr/1?a=1&b=2", "HTTP://example.com"] {
            let shown = url.replace('&', "&amp;");
            let link = page.link(url);
            assert!(link.contains(&format!("href=\"{shown}\"")), "{link}");
        }
        for url in [
            "javascript:alert(1)",
            " https://example.com",
            "data:text/html,x",
            "//example.com",
            "changes/T-1.md",
            "httpsx://example.com",
        ] {
            assert!(!page.link(url).contains("<a"), "{url}");
        }
        assert_eq!(page.link(""), NONE);
        // 이스케이프한 뒤에 가리면 `&`가 든 비밀값을 찾지 못한다
        let hidden = page.link("https://example.com/?t=token&value");
        assert!(
            !hidden.contains("token") && hidden.contains("***"),
            "{hidden}"
        );
        let long = "가".repeat(DETAIL_MAX) + "token&value";
        let run = RunRow {
            detail: long,
            ..RunRow::default()
        };
        assert!(!page.detail(&run).contains("token"));
    }

    #[test]
    fn unknown_values_are_said_to_be_missing() {
        let now = now();
        let masker = masker("없음-없음-없음");
        let page = Page {
            now: &now,
            masker: &masker,
        };
        let step = |name: &str| StepRow {
            name: name.into(),
            ..StepRow::default()
        };
        assert_eq!(page.step(&step("agent")).matches(NONE).count(), 2);
        let verify = page.step(&step("verify"));
        assert_eq!(
            (verify.matches(NONE).count(), verify.matches('–').count()),
            (0, 2)
        );
        assert_eq!(page.at(0), NONE);
        assert_eq!(
            [0, 9_999, 10_000, 1_234_567].map(cost),
            [NONE, "$0.01 미만", "$0.01", "$1.23"]
        );

        // 닫히기 전의 시도와 비용은 단계에서 센다
        let mut run = RunRow {
            attempts: 0,
            steps: vec![StepRow {
                attempt: 2,
                cost_micros: 5,
                ..step("agent")
            }],
            ..RunRow::default()
        };
        assert_eq!((attempts(&run), spent(&run)), ("2".into(), 5));
        run.outcome = "failed".into();
        assert_eq!((attempts(&run), spent(&run)), ("0".into(), 0));
        assert!(page
            .outcome(&run.outcome, &run.cause)
            .contains("원인 기록 없음"));
    }
}

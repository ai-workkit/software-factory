//! 계획의 일감과 창구의 일감을 잇는 판정. 계획에서 일감 글을 짓고, 창구가 준 일감에서 계획의 것을 찾는다.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use gocompat::gofmt::quote;
use regex::Regex;

use super::blocks::prose_lines;
use super::paths::is_one_file;
use super::re;
use super::spec::{allowed_paths, criteria, spec_problem, visible};
use super::taskplan::{is_id, Contents, Contract, Plan, PlannedTask};
use crate::core::{Status, Task};

/// 본문에서 어느 계획의 어느 일감인지 알리는 줄이다. `mark`가 쓴다.
static MARK: LazyLock<Regex> =
    LazyLock::new(|| re("^- 계획 `([A-Za-z0-9_-]+)`의 일감 `([A-Za-z0-9_-]+)`$"));

/// 그 아래에서 일감이 지킬 계약 파일을 알리는 줄이다. `contract_line`이 쓴다.
static CONTRACT: LazyLock<Regex> =
    LazyLock::new(|| re("^- 계약 `([^`]+)`의 SHA-256 `([0-9a-f]{64})`$"));
/// 그 아래에서 구현할 에이전트를 알리는 줄이다. `body`가 쓴다.
static AGENT: LazyLock<Regex> = LazyLock::new(|| re("^- 에이전트 `([^`]+)`$"));
/// 계약이나 에이전트를 적으려던 줄이다.
static ASSIGN_LIKE: LazyLock<Regex> =
    LazyLock::new(|| re("^[\t ]*[-*+][\t ]+(?:계약|에이전트)[\t ]"));

/// 계획이 일감에 정해 준 것이다. 실행은 계획 파일을 읽지 않고 일감의 본문에서 읽는다.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Assigned {
    pub contracts: Vec<Contract>,
    /// 설정의 `agents`에 있는 이름. 없으면 설정의 `agent`다
    pub agent: Option<String>,
}

/// 고정하지 않은 계약은 적을 값이 없어 없음이다.
fn contract_line(c: &Contract) -> Option<String> {
    let pin = c.sha256.as_ref()?;
    Some(format!("- 계약 `{}`의 SHA-256 `{pin}`\n", c.path))
}

/// 본문의 계획 표시 아래에 적힌 것을 읽는다. 표시가 없으면 계획의 일감이 아니라서 비어 있다.
/// 고치다 만 줄을 없는 것으로 읽으면 고정이 풀리거나 다른 에이전트가 돌므로 오류다.
pub fn assigned(body: &str) -> Result<Assigned, String> {
    let lines = prose_lines(body).map(str::trim_end);
    let lines = lines.skip_while(|l| !MARK.is_match(l)).skip(1);
    let mut out = Assigned::default();
    for line in lines.filter(|l| ASSIGN_LIKE.is_match(l)) {
        if let Some(contract) = read_contract(line) {
            out.contracts.push(contract);
            continue;
        }
        let name = AGENT.captures(line).and_then(|c| c.get(1));
        let Some(name) = name.map(|m| m.as_str()).filter(|n| is_id(n)) else {
            return Err(format!("일감의 `## 계획` 절의 줄을 읽지 못합니다: {line}"));
        };
        if out.agent.replace(name.into()).is_some() {
            return Err("일감의 `## 계획` 절에 에이전트를 둘 이상 적었습니다".into());
        }
    }
    Ok(out)
}

fn read_contract(line: &str) -> Option<Contract> {
    let found = CONTRACT.captures(line)?;
    let (path, pin) = (found.get(1)?.as_str(), found.get(2)?.as_str());
    is_one_file(path).then(|| Contract {
        path: path.into(),
        sha256: Some(pin.into()),
    })
}

fn mark(plan: &str, task: &str) -> String {
    format!("- 계획 `{plan}`의 일감 `{task}`")
}

/// 본문에 있는 표시의 계획과 일감이다. 코드 블록 안의 것은 세지 않는다.
fn marks(body: &str) -> Vec<(&str, &str)> {
    let read = |line| {
        let found = MARK.captures(line)?;
        Some((found.get(1)?.as_str(), found.get(2)?.as_str()))
    };
    prose_lines(body)
        .filter_map(|l| read(l.trim_end()))
        .collect()
}

/// 만들 일감의 본문이다. 선행 일감은 창구마다 적는 법이 달라 넣지 않는다.
pub fn body(plan: &Plan, task: &PlannedTask) -> String {
    let criteria: String = task
        .acceptance_criteria
        .iter()
        .map(|c| format!("- {c}\n"))
        .collect();
    let (head, paths) = (task.body.trim(), task.allowed_paths.join("`, `"));
    let mark = mark(plan.id.as_deref().unwrap_or_default(), &task.id);
    let contracts: String = plan.contracts.iter().filter_map(contract_line).collect();
    let agent = task.agent.as_ref();
    let agent = agent.map_or(String::new(), |name| format!("- 에이전트 `{name}`\n"));
    let sections = format!(
        "## 완료 조건\n\n{criteria}\n## 범위\n\n- 고쳐도 되는 경로: `{paths}`\n\n## 계획\n\n{mark}\n{contracts}{agent}"
    );
    if head.is_empty() {
        sections
    } else {
        format!("{head}\n\n{sections}")
    }
}

/// 창구의 일감을 팩토리가 읽는 대로 읽었을 때 계획과 다른 것의 키다. `blocked_by`는 계획의 선행 일감의 창구 ID다.
/// 사람이 고칠 수 있는 설명(`body`)은 견주지 않는다.
pub fn differences(
    plan: &Plan,
    planned: &PlannedTask,
    blocked_by: &[String],
    task: &Task,
) -> Vec<&'static str> {
    let read = visible(task);
    let assigned = assigned(&read.body).ok();
    let checks = [
        ("title", read.title == planned.title),
        ("blocked_by", read.blocked_by == blocked_by),
        (
            "acceptance_criteria",
            criteria(&read.body) == planned.acceptance_criteria,
        ),
        (
            "allowed_paths",
            allowed_paths(&read.body) == planned.allowed_paths,
        ),
        (
            "contracts",
            (assigned.as_ref()).is_some_and(|a| a.contracts == plan.contracts),
        ),
        (
            "agent",
            (assigned.as_ref()).is_some_and(|a| a.agent == planned.agent),
        ),
    ];
    let wrong = checks.into_iter().filter(|(_, same)| !same);
    wrong.map(|(key, _)| key).collect()
}

/// 선행 일감의 창구 ID다. `ids`는 계획의 일감 `id`마다의 창구 ID다.
pub fn blocked_by(task: &PlannedTask, ids: &BTreeMap<&str, String>) -> Vec<String> {
    let known = task.blocked_by.iter().filter_map(|id| ids.get(id.as_str()));
    known.cloned().collect()
}

/// 만들 일감(`draft`)을 창구가 읽을 모양으로 받아, 만들면 안 되는 까닭을 모두 찾는다.
/// `required`는 대상 레포가 정한 절 제목이다.
pub fn draft_problems(
    plan: &Plan,
    planned: &PlannedTask,
    blocked_by: &[String],
    draft: &Task,
    required: &[String],
) -> Vec<String> {
    let who = format!("일감 {}", quote(&planned.id));
    let mut out = Vec::new();
    if draft.status != Status::Draft {
        let status = draft.status.as_str();
        out.push(format!("{who}: 만들면 draft가 아니라 {status}가 됩니다"));
    }
    for key in differences(plan, planned, blocked_by, draft) {
        out.push(format!(
            "{who}: 만든 일감을 다시 읽으면 {key}가 계획과 다릅니다"
        ));
    }
    let read = visible(draft);
    let id = plan.id.as_deref().unwrap_or_default();
    if marks(&read.body) != [(id, planned.id.as_str())] {
        out.push(format!("{who}: 만든 일감에서 계획의 표시를 읽지 못합니다"));
    }
    if let Some(why) = spec_problem(&read.body, required) {
        out.push(format!("{who}: {why}"));
    }
    out
}

/// 계획의 일감 `id`마다 창구의 일감이다. 같은 표시가 둘이면 어느 것인지 정할 수 없어 오류다.
pub fn find<'a>(
    plan: &'a Plan,
    tasks: &'a [Task],
) -> Result<BTreeMap<&'a str, &'a Task>, Vec<String>> {
    let mut found: BTreeMap<&str, &Task> = BTreeMap::new();
    let mut problems = Vec::new();
    for planned in &plan.tasks {
        let want = (plan.id.as_deref().unwrap_or_default(), planned.id.as_str());
        let mut same = tasks.iter().filter(|t| marks(&t.body).contains(&want));
        if let Some(first) = same.next() {
            found.insert(want.1, first);
        }
        let more: Vec<String> = same.map(|t| t.id.clone()).collect();
        if let Some(first) = found.get(want.1).filter(|_| !more.is_empty()) {
            let (id, first, more) = (quote(want.1), &first.id, more.join(", "));
            problems.push(format!(
                "일감 {id}의 표시가 창구의 일감 여럿에 있습니다: {first}, {more} (하나만 남기고 본문의 표시 줄을 지웁니다)"
            ));
        }
    }
    if problems.is_empty() {
        Ok(found)
    } else {
        Err(problems)
    }
}

/// 계획의 일감이 지금 있는 자리다. 차례는 앞으로 나아가는 차례다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// 창구에 없음
    Missing,
    /// 사람이 아직 접수로 바꾸지 않음
    Draft,
    /// 접수됐지만 앞 일감이 끝나지 않음
    Waiting,
    /// 접수돼 차례를 기다림
    Ready,
    Running,
    /// 마지막 실행이 사람에게 넘어감
    Handed,
    Review,
    Done,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Missing => "없음",
            Stage::Draft => "접수 전",
            Stage::Waiting => "앞 일감 대기",
            Stage::Ready => "준비됨",
            Stage::Running => "도는 중",
            Stage::Handed => "사람 차례",
            Stage::Review => "검토 대기",
            Stage::Done => "끝남",
        }
    }
}

/// 계획이 어디까지 왔는지 크게 셀 때의 묶음이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Done,
    Active,
    Stuck,
    Queued,
}

impl Progress {
    pub const ALL: [Progress; 4] = [
        Progress::Done,
        Progress::Active,
        Progress::Stuck,
        Progress::Queued,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Progress::Done => "끝남",
            Progress::Active => "진행 중",
            Progress::Stuck => "막힘",
            Progress::Queued => "대기",
        }
    }

    pub fn of(stage: Stage) -> Progress {
        match stage {
            Stage::Done => Progress::Done,
            Stage::Running | Stage::Review => Progress::Active,
            Stage::Handed => Progress::Stuck,
            Stage::Missing | Stage::Draft | Stage::Waiting | Stage::Ready => Progress::Queued,
        }
    }
}

/// 저널에 있는 일감 하나의 가장 나중 실행이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LastRun {
    /// 창구 ID
    pub task: String,
    /// 도는 중이면 빈 값
    pub outcome: String,
    pub cause: String,
    /// 검토 요청의 주소
    pub url: String,
}

/// 계획의 일감 하나의 지금이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    /// 계획 안의 이름
    pub id: String,
    pub title: String,
    pub stage: Stage,
    /// 창구의 일감. 없으면 `None`
    pub task: Option<Task>,
    /// 아직 끝나지 않은 앞 일감의 계획 안 이름
    pub waits: Vec<String>,
    /// 창구의 일감이 계획과 다르면 그 키
    pub differs: Vec<&'static str>,
    /// 고정한 때와 지금 base의 내용이 다른 계약 파일. 있으면 사람이 이 일감을 다시 봐야 한다
    pub changed: Vec<String>,
    pub run: Option<LastRun>,
}

/// 일감 하나가 지켜야 하는 계약이다. 계획의 것과 일감에 적힌 것이 다르면 둘 다 본다.
fn pins(plan: &Plan, task: Option<&Task>) -> Vec<Contract> {
    // 읽지 못하는 줄은 `differences`가 알린다
    let written = task.and_then(|t| assigned(&visible(t).body).ok());
    let planned = plan.contracts.iter().cloned();
    planned
        .chain(written.unwrap_or_default().contracts)
        .collect()
}

/// 계획의 일감들이 고정한 계약 파일의 경로다. `standings`에 줄 지금 내용을 읽을 파일이다.
pub fn pinned_paths(plan: &Plan, tasks: &[Task]) -> Result<BTreeSet<String>, Vec<String>> {
    let found = find(plan, tasks)?;
    let tasks = found.into_values().map(Some).chain([None]);
    let pins = tasks.flat_map(|t| pins(plan, t));
    let pins = pins.filter(|c| c.sha256.is_some());
    Ok(pins.map(|c| c.path).collect())
}

/// 창구의 일감, 저널의 실행, base의 계약 파일에서 계획의 일감마다 지금을 셈한다. 계획에 적힌 차례다.
pub fn standings(
    plan: &Plan,
    tasks: &[Task],
    runs: &[LastRun],
    base: &Contents,
) -> Result<Vec<Standing>, Vec<String>> {
    let found = find(plan, tasks)?;
    let ids: BTreeMap<&str, String> = found.iter().map(|(id, t)| (*id, t.id.clone())).collect();
    let done = |id: &str| found.get(id).is_some_and(|t| t.status == Status::Done);
    let standing = |planned: &PlannedTask| {
        let task = found.get(planned.id.as_str()).copied();
        let run = task.and_then(|t| runs.iter().find(|r| r.task == t.id));
        let waits = planned.blocked_by.iter().filter(|id| !done(id));
        let waits: Vec<String> = waits.cloned().collect();
        let pins = pins(plan, task).into_iter();
        let changed: BTreeSet<String> = pins.filter(|c| c.changed(base)).map(|c| c.path).collect();
        Standing {
            id: planned.id.clone(),
            title: planned.title.clone(),
            stage: stage(task.map(|t| t.status), !waits.is_empty(), run),
            task: task.cloned(),
            waits,
            differs: task.map_or_else(Vec::new, |t| {
                differences(plan, planned, &blocked_by(planned, &ids), t)
            }),
            changed: changed.into_iter().collect(),
            run: run.cloned(),
        }
    };
    Ok(plan.tasks.iter().map(standing).collect())
}

fn stage(status: Option<Status>, waits: bool, run: Option<&LastRun>) -> Stage {
    let outcome = run.map_or("", |r| r.outcome.as_str());
    match status {
        None => Stage::Missing,
        Some(Status::Draft) => Stage::Draft,
        // 관문에서 막힌 일감은 준비 상태로 남는다. 그 밖의 결과는 사람이 다시 준비로 바꾼 것이다
        Some(Status::Ready) if outcome == "blocked" => Stage::Handed,
        Some(Status::Ready) if waits => Stage::Waiting,
        Some(Status::Ready) => Stage::Ready,
        Some(Status::InProgress)
            if matches!(outcome, "escalated" | "blocked" | "failed" | "no_change") =>
        {
            Stage::Handed
        }
        Some(Status::InProgress) => Stage::Running,
        Some(Status::Review) => Stage::Review,
        Some(Status::Done) => Stage::Done,
    }
}

/// 자리마다의 일감 수다. 하나도 없는 자리는 없다.
pub fn tally(all: &[Standing]) -> BTreeMap<Stage, usize> {
    let mut counts = BTreeMap::new();
    for one in all {
        *counts.entry(one.stage).or_default() += 1;
    }
    counts
}

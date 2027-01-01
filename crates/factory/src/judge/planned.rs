//! 계획의 일감과 창구의 일감을 잇는 판정. 계획에서 일감 글을 짓고, 창구가 준 일감에서 계획의 것을 찾는다.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use gocompat::gofmt::quote;
use regex::Regex;

use super::blocks::prose_lines;
use super::re;
use super::spec::{allowed_paths, criteria, spec_problem, visible};
use super::taskplan::{Plan, PlannedTask};
use crate::core::{Status, Task};

/// 본문에서 어느 계획의 어느 일감인지 알리는 줄이다. `mark`가 쓴다.
static MARK: LazyLock<Regex> =
    LazyLock::new(|| re("^- 계획 `([A-Za-z0-9_-]+)`의 일감 `([A-Za-z0-9_-]+)`$"));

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
pub fn body(plan: &str, task: &PlannedTask) -> String {
    let criteria: String = task
        .acceptance_criteria
        .iter()
        .map(|c| format!("- {c}\n"))
        .collect();
    let (head, paths) = (task.body.trim(), task.allowed_paths.join("`, `"));
    let mark = mark(plan, &task.id);
    let sections = format!(
        "## 완료 조건\n\n{criteria}\n## 범위\n\n- 고쳐도 되는 경로: `{paths}`\n\n## 계획\n\n{mark}\n"
    );
    if head.is_empty() {
        sections
    } else {
        format!("{head}\n\n{sections}")
    }
}

/// 창구의 일감을 팩토리가 읽는 대로 읽었을 때 계획과 다른 것의 키다. `blocked_by`는 계획의 선행 일감의 창구 ID다.
/// 사람이 고칠 수 있는 설명(`body`)은 견주지 않는다.
pub fn differences(plan: &PlannedTask, blocked_by: &[String], task: &Task) -> Vec<&'static str> {
    let read = visible(task);
    let checks = [
        ("title", read.title == plan.title),
        ("blocked_by", read.blocked_by == blocked_by),
        (
            "acceptance_criteria",
            criteria(&read.body) == plan.acceptance_criteria,
        ),
        (
            "allowed_paths",
            allowed_paths(&read.body) == plan.allowed_paths,
        ),
    ];
    let wrong = checks.into_iter().filter(|(_, same)| !same);
    wrong.map(|(key, _)| key).collect()
}

/// 만들 일감(`draft`)을 창구가 읽을 모양으로 받아, 만들면 안 되는 까닭을 모두 찾는다.
/// `required`는 대상 레포가 정한 절 제목이다.
pub fn draft_problems(
    id: &str,
    plan: &PlannedTask,
    blocked_by: &[String],
    draft: &Task,
    required: &[String],
) -> Vec<String> {
    let who = format!("일감 {}", quote(&plan.id));
    let mut out = Vec::new();
    if draft.status != Status::Draft {
        let status = draft.status.as_str();
        out.push(format!("{who}: 만들면 draft가 아니라 {status}가 됩니다"));
    }
    for key in differences(plan, blocked_by, draft) {
        out.push(format!(
            "{who}: 만든 일감을 다시 읽으면 {key}가 계획과 다릅니다"
        ));
    }
    let read = visible(draft);
    if marks(&read.body) != [(id, plan.id.as_str())] {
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

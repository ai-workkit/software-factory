//! 검사를 통과한 계획의 일감을 창구에 draft로 만들고 다시 찾는다. 접수로 바꾸는 길은 없다.

use std::collections::{BTreeMap, BTreeSet};

use gocompat::gofmt::quote;

use crate::core::Task;
use crate::io::host::Clock;
use crate::io::state::{PlanNote, PlanNotes};
use crate::judge::outgoing::{Masked, Masker};
use crate::judge::planned::{
    blocked_by, body, differences, draft_problems, find, pinned_paths, standings, LastRun, Standing,
};
use crate::judge::taskplan::{Contents, Plan, PlannedTask};
use crate::roles::{Cancel, PlanDraft, PlanTracker, RoleError};

/// 계획의 일감을 다루는 데 쓰는 바깥이다.
pub struct PlanDeps<'a> {
    pub tracker: &'a dyn PlanTracker,
    pub masker: &'a Masker,
    /// 이 계획이 일감을 만든 기록
    pub notes: PlanNotes,
    pub now: Clock,
}

/// 창구에 있는 계획의 일감 하나다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    /// 계획 안의 이름
    pub id: String,
    /// 창구 ID
    pub task: String,
    /// 이번에 만들었는지. 거짓이면 전부터 있던 것이다
    pub created: bool,
    /// 전부터 있던 것이 계획과 다르면 그 키
    pub differs: Vec<&'static str>,
}

impl PlanDeps<'_> {
    fn failed(&self, what: &str, e: &RoleError) -> Vec<Masked> {
        vec![self.masker.text(&format!("{what}: {e}"))]
    }

    fn masked(&self, problems: Vec<String>) -> Vec<Masked> {
        problems.iter().map(|p| self.masker.text(p)).collect()
    }

    /// 기록 가운데 창구의 목록에 아직 빠질 수 있는 것이다.
    fn fresh(&self) -> Result<BTreeMap<String, PlanNote>, RoleError> {
        let mut notes = self.notes.load()?;
        let now = (self.now)().timestamp();
        let lag = self.tracker.lag();
        notes.retain(|_, note| now.duration_since(note.asked_at) < lag);
        Ok(notes)
    }

    /// 창구의 일감이다. 방금 만들어 목록에 없는 것은 하나씩 물어 더한다.
    fn tasks(
        &self,
        cx: &Cancel,
        fresh: &BTreeMap<String, PlanNote>,
    ) -> Result<Vec<Task>, RoleError> {
        let mut tasks = self.tracker.planned(cx)?;
        for note in fresh.values().filter(|n| !n.task.is_empty()) {
            if !tasks.iter().any(|t| t.id == note.task) {
                tasks.push(self.tracker.get(cx, &note.task)?);
            }
        }
        Ok(tasks)
    }
}

/// 계획의 일감 가운데 창구에 없는 것을 기다리는 차례대로 만든다. 만들 것을 모두 미리 지어 보고 하나라도 문제가 있으면 만들지 않는다.
/// 도중에 실패하면 그때까지의 것과 까닭을 함께 준다. 다시 부르면 남은 것만 만든다.
pub fn apply(
    cx: &Cancel,
    d: &PlanDeps,
    plan: &Plan,
    required: &[String],
) -> (Vec<Applied>, Result<(), Vec<Masked>>) {
    let mut done = Vec::new();
    let ended = apply_to(cx, d, plan, required, &mut done);
    (done, ended)
}

fn apply_to(
    cx: &Cancel,
    d: &PlanDeps,
    plan: &Plan,
    required: &[String],
    done: &mut Vec<Applied>,
) -> Result<(), Vec<Masked>> {
    let mut notes = d.fresh().map_err(|e| d.failed("만들기 기록", &e))?;
    let tasks = d.tasks(cx, &notes);
    let tasks = tasks.map_err(|e| d.failed("창구의 일감 읽기", &e))?;
    let found = find(plan, &tasks).map_err(|p| d.masked(p))?;

    // 아직 없는 선행 일감의 자리에는 적힌 차례의 번호를 넣어 본다
    let mut ids: BTreeMap<&str, String> = BTreeMap::new();
    for (i, task) in plan.tasks.iter().enumerate() {
        let known = found.get(task.id.as_str()).map(|t| t.id.clone());
        ids.insert(&task.id, known.unwrap_or_else(|| (i + 1).to_string()));
    }
    let draft_of = |task: &PlannedTask, ids: &BTreeMap<&str, String>| PlanDraft {
        title: d.masker.text(&task.title),
        body: d.masker.text(&body(plan, task)),
        blocked_by: blocked_by(task, ids),
    };
    let mut problems = Vec::new();
    for task in &plan.tasks {
        if found.contains_key(task.id.as_str()) {
            continue;
        }
        let who = quote(&task.id);
        if notes.contains_key(&task.id) {
            let minutes = d.tracker.lag().as_mins();
            problems.push(format!("일감 {who}: 조금 전에 만들기를 불렀는데 창구에서 아직 보이지 않습니다. 둘이 생기지 않게 {minutes}분 뒤에 다시 부릅니다"));
            continue;
        }
        let draft = draft_of(task, &ids);
        if draft.title.as_str() != task.title || draft.body.as_str() != body(plan, task) {
            problems.push(format!("일감 {who}: 글에 비밀값이 들어 있습니다"));
            continue;
        }
        let read = d.tracker.preview(&draft);
        let read = read.map_err(|e| d.failed(&format!("일감 {who}"), &e))?;
        problems.extend(draft_problems(
            plan,
            task,
            &draft.blocked_by,
            &read,
            required,
        ));
    }
    if !problems.is_empty() {
        return Err(d.masked(problems));
    }

    for task in plan.order() {
        if let Some(there) = found.get(task.id.as_str()) {
            done.push(Applied {
                id: task.id.clone(),
                task: there.id.clone(),
                created: false,
                differs: differences(plan, task, &blocked_by(task, &ids), there),
            });
            continue;
        }
        let what = format!("일감 {} 만들기", quote(&task.id));
        if let Some(why) = cx.reason() {
            return Err(d.failed(&what, &RoleError::Stopped(why)));
        }
        let made = create(cx, d, &mut notes, &task.id, &draft_of(task, &ids));
        let made = made.map_err(|e| d.failed(&what, &e))?;
        ids.insert(&task.id, made.clone());
        done.push(Applied {
            id: task.id.clone(),
            task: made,
            created: true,
            differs: Vec::new(),
        });
    }
    Ok(())
}

/// 계획의 일감마다의 지금이다. 읽기만 한다. 만들기 기록도 읽으므로 방금 만든 일감도 안다.
/// `base`는 받은 경로의 지금 내용을 준다. 고정한 계약이 없으면 부르지 않는다.
pub fn plan_standings(
    cx: &Cancel,
    d: &PlanDeps,
    plan: &Plan,
    runs: &[LastRun],
    base: &dyn Fn(&BTreeSet<String>) -> Result<Contents, String>,
) -> Result<Vec<Standing>, Vec<Masked>> {
    let notes = d.fresh().map_err(|e| d.failed("만들기 기록", &e))?;
    let tasks = d.tasks(cx, &notes);
    let tasks = tasks.map_err(|e| d.failed("창구의 일감 읽기", &e))?;
    let paths = pinned_paths(plan, &tasks).map_err(|p| d.masked(p))?;
    let now = if paths.is_empty() {
        Contents::new()
    } else {
        base(&paths).map_err(|e| d.masked(vec![format!("계약 파일 읽기: {e}")]))?
    };
    standings(plan, &tasks, runs, &now).map_err(|p| d.masked(p))
}

/// 일감 하나를 만든다. 답을 받지 못하면 만들어졌는지 알 수 없으므로 부르기 전에 먼저 적는다.
/// 목록이 늦지 않는 창구는 목록이 곧 기록이라 적지 않는다.
fn create(
    cx: &Cancel,
    d: &PlanDeps,
    notes: &mut BTreeMap<String, PlanNote>,
    id: &str,
    draft: &PlanDraft,
) -> Result<String, RoleError> {
    if d.tracker.lag().is_zero() {
        return d.tracker.create_planned(cx, draft);
    }
    let asked_at = (d.now)().timestamp();
    let mut note = PlanNote {
        asked_at,
        task: String::new(),
    };
    notes.insert(id.into(), note.clone());
    d.notes.save(notes)?;
    let made = d.tracker.create_planned(cx, draft);
    match &made {
        Ok(task) => {
            note.task.clone_from(task);
            notes.insert(id.into(), note);
        }
        // 창구가 요청을 거절했으면 만들어지지 않았다
        Err(RoleError::Http {
            status: 400..=499, ..
        }) => {
            notes.remove(id);
        }
        Err(_) => return made,
    }
    d.notes.save(notes)?;
    made
}

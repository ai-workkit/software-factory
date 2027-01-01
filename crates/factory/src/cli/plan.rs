//! `plan check`, `plan apply`. 계획 파일을 읽어 문제를 모두 보이고, 문제가 없는 계획의 일감을 창구에 draft로 만든다.

use std::io::Write;
use std::path::Path;

use super::{print, Command, Ended, Failure, Project};
use crate::io::host;
use crate::io::state::PlanNotes;
use crate::io::workspace::{plan_base, RepoRef};
use crate::judge::outgoing::Masker;
use crate::judge::taskplan::{self, Plan};
use crate::pipeline::{apply, Applied, PlanDeps};
use crate::roles::{Cancel, PlanTracker};

const USAGE: &str = "쓰는 법: factory plan check|apply <계획 파일>";

/// 프로젝트가 있어야 하는 하위 명령이다.
pub(super) fn read(args: &[String]) -> Result<Command, String> {
    match args {
        [what, file] if what == "apply" && !file.is_empty() => Ok(Command::PlanApply(file.into())),
        _ => Err(USAGE.into()),
    }
}

/// `plan check`. 프로젝트 설정과 일감 창구에는 닿지 않는다.
pub(super) fn check(args: &[String], out: &mut dyn Write, masker: &Masker) -> Result<(), Failure> {
    let [path] = args else {
        return Err(Failure::Error(masker.text(USAGE)));
    };
    let plan = read_plan(Path::new(path), out, masker)?;
    let (tasks, requirements) = (plan.tasks.len(), plan.requirements.len());
    let line = format!("통과\t{path}\t일감 {tasks}개, 요구사항 {requirements}개");
    print(out, &line, masker)
}

/// 계획 파일을 읽고 검사한다. 문제가 있으면 모두 찍는다.
fn read_plan(path: &Path, out: &mut dyn Write, masker: &Masker) -> Result<Plan, Failure> {
    let text = host::read_config(path).map_err(|e| Failure::Error(masker.text(&e.to_string())))?;
    taskplan::check(&text).or_else(|problems| refuse(path, &problems, out, masker))
}

fn refuse<T>(
    path: &Path,
    problems: &[String],
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<T, Failure> {
    for problem in problems {
        print(out, problem, masker)?;
    }
    let (path, n) = (path.display(), problems.len());
    Err(Failure::Error(masker.text(&format!("{path}: 문제 {n}개"))))
}

/// 일감으로 만들었거나 만들 계획을 읽는다. 창구에서 다시 찾으려면 이름이 있어야 한다.
fn named(plan: &Plan) -> Result<&str, String> {
    let why =
        "계획에 id가 없습니다. 창구에서 이 계획의 일감을 알아볼 이름을 적습니다 (예: id: login)";
    plan.id.as_deref().ok_or_else(|| why.into())
}

impl Project {
    pub(super) fn plan_apply(
        &self,
        cx: &Cancel,
        file: &Path,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let plan = read_plan(file, out, &self.masker)?;
        let id = named(&plan)?;
        self.checked()?;
        let tracker = self.tracker()?;
        let tracker = self.planner(tracker.planner())?;
        let state = self.state_dir();
        host::make_state_dir(&state).map_err(|e| e.to_string())?;
        let _held = host::lock(&state).map_err(|e| e.to_string())?;

        let repo = RepoRef {
            url: self.config.repo.url.clone(),
            base: self.config.repo.base.clone(),
            commit: self.config.workspace_commit.clone(),
        };
        let base = plan_base(cx, &repo, &state.join("work"), &plan.contracts);
        let (required, missing) = base.map_err(|e| e.to_string())?;
        if !missing.is_empty() {
            let line = |path| format!("계약 파일이 대상 레포의 {}에 없습니다: {path}", repo.base);
            let problems: Vec<String> = missing.iter().map(line).collect();
            return Ok(refuse(file, &problems, out, &self.masker)?);
        }
        let deps = PlanDeps {
            tracker,
            masker: &self.masker,
            notes: self.plan_notes(id),
            now: host::now,
        };
        let (done, ended) = apply(cx, &deps, &plan, &required);
        let lines: Vec<String> = done.iter().map(applied_line).collect();
        self.print_lines(out, &lines)?;
        let Err(problems) = ended else { return Ok(()) };
        // 이미 가린 글이다
        for problem in &problems {
            print(out, problem.as_str(), &self.masker)?;
        }
        let (made, all) = (done.len(), plan.tasks.len());
        let why = format!("계획의 일감 {all}개 가운데 {made}개까지 되었습니다. 까닭을 고치고 다시 부르면 남은 것만 만듭니다");
        Err(why.into())
    }

    fn plan_notes(&self, plan: &str) -> PlanNotes {
        PlanNotes {
            path: self.state_dir().join("plans").join(format!("{plan}.json")),
        }
    }

    fn planner<'a>(
        &self,
        planner: Option<&'a dyn PlanTracker>,
    ) -> Result<&'a dyn PlanTracker, String> {
        let kind = &self.config.tracker.kind;
        planner.ok_or_else(|| {
            format!("tracker.kind {kind}에는 계획을 쓸 수 없습니다 (localmd, github만). 만든 일감이 draft로 남는다고 보장하지 못합니다")
        })
    }
}

fn applied_line(one: &Applied) -> String {
    let what = if one.created { "만듦" } else { "있음" };
    let differs = match one.differs.as_slice() {
        [] => String::new(),
        keys => format!("\t계획과 다름: {}", keys.join(", ")),
    };
    format!("{what}\t{}\t일감 {}{differs}", one.id, one.task)
}

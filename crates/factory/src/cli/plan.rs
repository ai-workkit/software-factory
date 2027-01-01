//! `plan check`, `plan apply`, `plan status`. 계획 파일을 읽어 문제를 모두 보이고, 문제가 없는 계획의 일감을 창구에 draft로 만들고, 그 일감들의 지금을 보인다.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use super::status::read_journal;
use super::{print, Command, Ended, Failure, Project};
use crate::config::ProjectConfig;
use crate::io::host;
use crate::io::state::PlanNotes;
use crate::io::workspace::{base_contents, plan_base};
use crate::judge::outgoing::{Masked, Masker};
use crate::judge::planned::{tally, LastRun, Standing};
use crate::judge::taskplan::{self, Plan};
use crate::pipeline::{apply, plan_standings, Applied, PlanDeps};
use crate::roles::{Cancel, PlanTracker};

const USAGE: &str = "쓰는 법: factory plan check|apply|status <계획 파일>";

/// 프로젝트가 있어야 하는 하위 명령이다.
pub(super) fn read(args: &[String]) -> Result<Command, String> {
    match args {
        [what, file] if what == "apply" && !file.is_empty() => Ok(Command::PlanApply(file.into())),
        [what, file] if what == "status" && !file.is_empty() => {
            Ok(Command::PlanStatus(file.into()))
        }
        _ => Err(USAGE.into()),
    }
}

/// `plan check`. 일감 창구에는 닿지 않는다. 프로젝트 설정(`config`)은 일감이 에이전트를 골랐을 때만 읽는다.
pub(super) fn check(
    args: &[String],
    config: &Path,
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<(), Failure> {
    let [path] = args else {
        return Err(Failure::Error(masker.text(USAGE)));
    };
    let agents = || {
        let text = host::read_config(config).map_err(|e| e.to_string())?;
        let config = ProjectConfig::parse(&config.to_string_lossy(), &text);
        config
            .and_then(|c| c.agent_names())
            .map_err(|e| e.to_string())
    };
    let plan = read_plan(Path::new(path), agents, out, masker)?;
    let (tasks, requirements) = (plan.tasks.len(), plan.requirements.len());
    let line = format!("통과\t{path}\t일감 {tasks}개, 요구사항 {requirements}개");
    print(out, &line, masker)
}

/// 계획 파일을 읽고 검사한다. 문제가 있으면 모두 찍는다.
fn read_plan(
    path: &Path,
    agents: impl FnOnce() -> Result<BTreeSet<String>, String>,
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<Plan, Failure> {
    let text = host::read_config(path).map_err(|e| Failure::Error(masker.text(&e.to_string())))?;
    taskplan::check(&text, agents).or_else(|problems| refuse(path, &problems, out, masker))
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
    fn read_plan(&self, file: &Path, out: &mut dyn Write) -> Result<Plan, Failure> {
        read_plan(file, || self.agent_names(), out, &self.masker)
    }

    fn agent_names(&self) -> Result<BTreeSet<String>, String> {
        self.config.agent_names().map_err(|e| e.to_string())
    }

    pub(super) fn plan_apply(
        &self,
        cx: &Cancel,
        file: &Path,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let plan = self.read_plan(file, out)?;
        let id = named(&plan)?;
        self.checked()?;
        let tracker = self.tracker()?;
        let tracker = self.planner(tracker.planner())?;
        let state = self.state_dir();
        host::make_state_dir(&state).map_err(|e| e.to_string())?;
        let _held = host::lock(&state).map_err(|e| e.to_string())?;

        let repo = self.repo_ref();
        let paths = plan.contracts.iter().map(|c| &c.path);
        let base = plan_base(cx, &repo, &state.join("work"), paths);
        let (required, now) = base.map_err(|e| e.to_string())?;
        let contracts = plan.contracts.iter();
        let problems = contracts.filter_map(|c| c.problem(&now, &repo.base));
        let problems: Vec<String> = problems.collect();
        if !problems.is_empty() {
            return Ok(refuse(file, &problems, out, &self.masker)?);
        }
        let deps = self.plan_deps(tracker, id);
        let (done, ended) = apply(cx, &deps, &plan, &required);
        let lines: Vec<String> = done.iter().map(applied_line).collect();
        self.print_lines(out, &lines)?;
        let Err(problems) = ended else { return Ok(()) };
        self.print_masked(out, &problems)?;
        let (made, all) = (done.len(), plan.tasks.len());
        let why = format!("계획의 일감 {all}개 가운데 {made}개까지 되었습니다. 까닭을 고치고 다시 부르면 남은 것만 만듭니다");
        Err(why.into())
    }

    /// `plan status`. 읽기만 하고 잠금을 쥐지 않아 `poll`이 도는 중에도 된다.
    pub(super) fn plan_status(
        &self,
        cx: &Cancel,
        file: &Path,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let plan = self.read_plan(file, out)?;
        let runs = || {
            let runs = read_journal(&self.journal(), |r| r.latest())?;
            Ok(runs.into_iter().map(last_run).collect())
        };
        match self.standings(cx, &plan, runs)? {
            Ok(all) => self.print_lines(out, &status_lines(&all)),
            Err(problems) => {
                self.print_masked(out, &problems)?;
                Err(format!("{}: 일감의 상태를 알 수 없습니다", file.display()).into())
            }
        }
    }

    /// 현황 페이지에 넣을 계획과 일감마다의 지금이다. `runs`는 일감마다 가장 나중 실행이다.
    pub(super) fn plan_now(
        &self,
        cx: &Cancel,
        file: &Path,
        runs: Vec<LastRun>,
    ) -> Result<(Plan, Vec<Standing>), String> {
        let text = host::read_config(file).map_err(|e| e.to_string())?;
        let plan = taskplan::check(&text, || self.agent_names())
            .map_err(|problems| problems.join("\n"))?;
        let all = self.standings(cx, &plan, || Ok(runs))?;
        let all = all.map_err(|problems| {
            let problems: Vec<&str> = problems.iter().map(Masked::as_str).collect();
            problems.join("\n")
        })?;
        Ok((plan, all))
    }

    fn standings(
        &self,
        cx: &Cancel,
        plan: &Plan,
        runs: impl FnOnce() -> Result<Vec<LastRun>, String>,
    ) -> Result<Result<Vec<Standing>, Vec<Masked>>, String> {
        let id = named(plan)?;
        self.checked()?;
        let tracker = self.tracker()?;
        let deps = self.plan_deps(self.planner(tracker.planner())?, id);
        let runs = runs()?;
        let repo = self.repo_ref();
        // 상태 폴더를 만들지 않게 임시 폴더에 받는다
        let base = |paths: &BTreeSet<String>| {
            host::in_temp_dir("factory-base-", |dir| {
                base_contents(cx, &repo, dir, paths).map_err(|e| e.to_string())
            })
        };
        Ok(plan_standings(cx, &deps, plan, &runs, &base))
    }

    fn print_masked(&self, out: &mut dyn Write, problems: &[Masked]) -> Result<(), Ended> {
        let lines: Vec<String> = problems.iter().map(|p| p.as_str().into()).collect();
        self.print_lines(out, &lines)
    }

    fn plan_deps<'a>(&'a self, tracker: &'a dyn PlanTracker, plan: &str) -> PlanDeps<'a> {
        PlanDeps {
            tracker,
            masker: &self.masker,
            notes: PlanNotes {
                path: self.state_dir().join("plans").join(format!("{plan}.json")),
            },
            now: host::now,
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

fn last_run(run: journal::Latest) -> LastRun {
    LastRun {
        task: run.task_id,
        outcome: run.outcome,
        cause: run.cause,
        url: run.url,
    }
}

/// 첫 줄은 자리마다의 수이고, 그 아래가 계획에 적힌 차례의 일감이다.
fn status_lines(all: &[Standing]) -> Vec<String> {
    let counts = tally(all);
    let counts: Vec<String> = counts
        .iter()
        .map(|(stage, n)| format!("{} {n}", stage.name()))
        .collect();
    let mut first = format!("일감 {}개: {}", all.len(), counts.join(", "));
    let changed = all.iter().filter(|one| !one.changed.is_empty()).count();
    if changed > 0 {
        first += &format!("\t계약이 바뀜 {changed}");
    }
    let mut out = vec![first];
    out.extend(all.iter().map(status_line));
    out
}

fn status_line(one: &Standing) -> String {
    let (task, url) = one.task.as_ref().map_or(("-", ""), |t| (&t.id, &t.url));
    let (run, pull) = match &one.run {
        None => ("-".to_string(), ""),
        Some(r) if r.outcome.is_empty() => ("실행 중".to_string(), r.url.as_str()),
        Some(r) if r.cause.is_empty() => (r.outcome.clone(), r.url.as_str()),
        Some(r) => (format!("{}({})", r.outcome, r.cause), r.url.as_str()),
    };
    let mut line = format!(
        "  {}\t{}\t일감 {task}\t{run}\t{}",
        one.id,
        one.stage.name(),
        one.title
    );
    for (what, list) in [
        ("기다림", one.waits.join(", ")),
        ("계약이 바뀜", one.changed.join(", ")),
        ("계획과 다름", one.differs.join(", ")),
    ] {
        if !list.is_empty() {
            line += &format!("\t{what}: {list}");
        }
    }
    for address in [url, pull].iter().filter(|a| !a.is_empty()) {
        line += &format!("\t{address}");
    }
    line
}

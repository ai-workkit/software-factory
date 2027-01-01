//! `board`. 프로젝트들의 저널을 읽어 현황 페이지(HTML 파일 하나)를 만든다.
//!
//! 저널의 상태를 바꾸지 않는다. 일감 창구와 base는 계획(`-plan`)을 줄 때만 읽는다. 읽지 못한 것은 그 자리에 까닭을 적는다.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use gocompat::flags::{self, Def};
use journal::{JournalError, Reader, RunRow};

use super::digest::known_secrets;
use super::page::{render, PlanNow, Section};
use super::{base_env, print, project_name, value, Failure, Opening, Project, Quiet};
use crate::io::{host, page};
use crate::judge::outgoing::{Masker, Secrets};
use crate::judge::planned::LastRun;
use crate::roles::Cancel;

const FLAGS: &[Def] = &[value("out"), value("plan")];
const USAGE: &str =
    "쓰는 법: factory [-c 설정 | -C 폴더] board -out <만들 HTML 파일> [-plan <계획 파일>]";

/// 저널이 아직 없는 프로젝트는 오류가 아니다. 읽지 못한 프로젝트가 있으면 나머지로 페이지를 만들고 오류로 끝낸다.
pub(super) fn command(
    cx: &Cancel,
    configs: &[PathBuf],
    args: &[String],
    out: &mut dyn Write,
    base: &Masker,
) -> Result<(), Failure> {
    let usage = || Failure::Error(base.text(USAGE));
    let given = flags::parse(args, FLAGS, "", &mut Quiet).map_err(|_| usage())?;
    let to = given.string("out");
    if given.narg() != 0 || to.is_empty() {
        return Err(usage());
    }
    let plan = given.is_set("plan").then(|| given.string("plan"));
    if plan.is_some() && configs.len() != 1 {
        let why = "-plan은 프로젝트 하나에만 씁니다 (-c로 줍니다)";
        return Err(Failure::Error(base.text(why)));
    }

    let mut hidden: Vec<String> = base_env()?.into_iter().map(|(_, value)| value).collect();
    let (mut sections, mut journals, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for path in configs {
        hidden.extend(known_secrets(path).0);
        // `-c factory.yaml`이면 폴더의 이름이 경로에 없다
        let path = host::absolute(path).unwrap_or_else(|_| path.clone());
        let name = project_name(&path);
        let read = Project::read(&path, &Opening::default()).and_then(|project| {
            project.readable()?;
            Ok(project)
        });
        let mut now = None;
        let runs = match read {
            Ok(project) => {
                journals.push(project.journal());
                let runs = read_runs(&project.journal());
                now = plan.map(|file| plan_now(cx, &project, Path::new(file), &runs));
                match runs {
                    Ok(runs) => Ok(runs),
                    Err(JournalError::Missing(_)) => {
                        Err("저널이 아직 없음. 이 프로젝트에서 일감을 돌린 적이 없음".into())
                    }
                    Err(why) => {
                        failed.push(format!("{name}: {why}"));
                        Err(why.to_string())
                    }
                }
            }
            Err(why) => {
                failed.push(format!("{name}: {why}"));
                Err(why)
            }
        };
        if let Some(Err(why)) = &now {
            failed.push(format!("{name}의 계획: {why}"));
        }
        sections.push(Section {
            name,
            plan: now,
            runs,
        });
    }
    // 한 파일에 여러 프로젝트의 글이 들어가므로 모든 프로젝트의 비밀값을 가린다
    let numbered = hidden.into_iter().enumerate();
    let secrets: Secrets = numbered.map(|(i, v)| (i.to_string(), v)).collect();
    let masker = Masker::new(&secrets);

    let html = render(&sections, &host::now(), &masker);
    let saved = page::save(Path::new(to), &html, page::mode_of(&journals));
    saved.map_err(|e| Failure::Error(masker.text(&e)))?;
    print(out, &format!("만듦\t{to}"), &masker)?;
    if failed.is_empty() {
        return Ok(());
    }
    Err(Failure::Error(masker.text(&failed.join("\n"))))
}

/// 저널이 없거나 비었으면 창구만 보고 세고 그렇게 적는다. 있는데 읽지 못하면 막힌 일감을 도는 중으로 세게 되므로 세지 않는다.
fn plan_now(
    cx: &Cancel,
    project: &Project,
    file: &Path,
    runs: &Result<Vec<RunRow>, JournalError>,
) -> Result<PlanNow, String> {
    let (runs, note) = match runs {
        Ok(runs) if runs.is_empty() => (Vec::new(), "저널에 실행이 없어 창구의 상태만으로 셈"),
        Ok(runs) => (last_runs(runs), ""),
        Err(JournalError::Missing(_)) => (Vec::new(), "저널이 아직 없어 창구의 상태만으로 셈"),
        Err(why) => return Err(format!("저널을 읽지 못해 셈하지 않음: {why}")),
    };
    let (plan, standings) = project.plan_now(cx, file, runs)?;
    Ok(PlanNow {
        plan,
        standings,
        note,
    })
}

/// 일감마다 가장 나중 실행이다. `runs`는 열린 차례다.
fn last_runs(runs: &[RunRow]) -> Vec<LastRun> {
    let last: BTreeMap<&str, &RunRow> = runs.iter().map(|r| (&*r.task_id, r)).collect();
    let run = |r: &RunRow| LastRun {
        task: r.task_id.clone(),
        outcome: r.outcome.clone(),
        cause: r.cause.clone(),
        url: r.url.clone(),
    };
    last.into_values().map(run).collect()
}

fn read_runs(journal: &Path) -> Result<Vec<RunRow>, JournalError> {
    Reader::open(journal)?.runs()
}

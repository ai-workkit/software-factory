//! `plan check`. 계획 파일을 읽어 문제를 모두 보인다. 프로젝트 설정과 일감 창구에는 닿지 않는다.

use std::io::Write;
use std::path::Path;

use super::{print, Failure};
use crate::io::host;
use crate::judge::outgoing::Masker;
use crate::judge::taskplan::check;

const USAGE: &str = "쓰는 법: factory plan check <계획 파일>";

pub(super) fn command(
    args: &[String],
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    let path = match args {
        [what, path] if what == "check" => path,
        _ => return Err(fail(USAGE)),
    };
    let text = host::read_config(Path::new(path)).map_err(|e| fail(&e.to_string()))?;
    match check(&text) {
        Ok(plan) => {
            let (tasks, requirements) = (plan.tasks.len(), plan.requirements.len());
            let line = format!("통과\t{path}\t일감 {tasks}개, 요구사항 {requirements}개");
            print(out, &line, masker)
        }
        Err(problems) => {
            for problem in &problems {
                print(out, problem, masker)?;
            }
            Err(fail(&format!("{path}: 문제 {}개", problems.len())))
        }
    }
}

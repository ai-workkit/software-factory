//! `board`. 프로젝트들의 저널만 읽어 현황 페이지(HTML 파일 하나)를 만든다.
//!
//! 저널의 상태를 바꾸지 않고, 일감 창구와 결과물 창구에 묻지 않는다. 읽지 못한 프로젝트는 그 자리에 까닭을 적는다.

use std::io::Write;
use std::path::{Path, PathBuf};

use gocompat::flags::{self, Def};
use journal::{JournalError, Reader, RunRow};

use super::digest::known_secrets;
use super::page::{render, Section};
use super::{base_env, print, project_name, value, Failure, Opening, Project, Quiet};
use crate::io::{host, page};
use crate::judge::outgoing::{Masker, Secrets};

const FLAGS: &[Def] = &[value("out")];
const USAGE: &str = "쓰는 법: factory [-c 설정 | -C 폴더] board -out <만들 HTML 파일>";

/// 저널이 아직 없는 프로젝트는 오류가 아니다. 읽지 못한 프로젝트가 있으면 나머지로 페이지를 만들고 오류로 끝낸다.
pub(super) fn command(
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

    let mut hidden: Vec<String> = base_env()?.into_iter().map(|(_, value)| value).collect();
    let (mut sections, mut journals, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for path in configs {
        hidden.extend(known_secrets(path).0);
        // `-c factory.yaml`이면 폴더의 이름이 경로에 없다
        let path = host::absolute(path).unwrap_or_else(|_| path.clone());
        let name = project_name(&path);
        let read = Project::read(&path, &Opening::default()).and_then(|project| {
            project.readable()?;
            journals.push(project.journal());
            Ok(project.journal())
        });
        let runs = match read.map(|journal| read_runs(&journal)) {
            Ok(Ok(runs)) => Ok(runs),
            Ok(Err(JournalError::Missing(_))) => {
                Err("저널이 아직 없음. 이 프로젝트에서 일감을 돌린 적이 없음".into())
            }
            Ok(Err(why)) => {
                failed.push(format!("{name}: {why}"));
                Err(why.to_string())
            }
            Err(why) => {
                failed.push(format!("{name}: {why}"));
                Err(why)
            }
        };
        sections.push(Section { name, runs });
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

fn read_runs(journal: &Path) -> Result<Vec<RunRow>, JournalError> {
    Reader::open(journal)?.runs()
}

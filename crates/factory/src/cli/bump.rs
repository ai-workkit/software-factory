//! `bump`. 취약점 점검 결과를 읽어 `go.mod`의 버전만 올리는 일감을 만든다. 점검 도구는 부르지 않고 그 결과 파일만 읽는다.

use std::io::Write;
use std::path::PathBuf;

use gocompat::flags::{self, Def};

use super::{print, value, Agents, Command, Ended, Failure, Project, Quiet};
use crate::io::host;
use crate::judge::bump::{read_report, Found};
use crate::pipeline;
use crate::roles::Cancel;

const OPTIONS: &[Def] = &[value("root")];
const USAGE: &str = "쓰는 법: factory bump [-root 점검한 폴더] <osv-scanner의 JSON 파일>";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct BumpOptions {
    /// 적지 않았으면 빈 글
    root: String,
    report: PathBuf,
}

pub(super) fn read(args: &[String]) -> Result<Command, String> {
    let given = flags::parse(args, OPTIONS, "", &mut Quiet).map_err(|_| USAGE)?;
    if given.narg() != 1 || given.arg(0).is_empty() {
        return Err(USAGE.into());
    }
    Ok(Command::Bump(BumpOptions {
        root: given.string("root").to_string(),
        report: given.arg(0).into(),
    }))
}

impl Project {
    pub(super) fn bump(
        &self,
        cx: &Cancel,
        o: &BumpOptions,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let shown = o.report.display();
        let text = host::read_config(&o.report).map_err(|e| e.to_string())?;
        let found = read_report(&text, &o.root).map_err(|e| format!("{shown}: {e}"))?;
        let checked = self.checked()?;
        let Some((_held, deps)) = self.open(cx, checked, Agents::Unused)? else {
            return Ok(());
        };
        for one in &found {
            let line = match one {
                Found::Skipped { what, why } => format!("건너뜀\t{what}\t{why}"),
                Found::Raise { bump, advisories } => {
                    let made = pipeline::propose(cx, &deps, bump, advisories);
                    let made = made.map_err(Failure::Error)?;
                    let did = if made.created { "만듦" } else { "있음" };
                    let (from, to, id) = (&bump.from, &bump.to, &made.id);
                    let place = format!("{} {}", bump.manifest, bump.module);
                    format!("{did}\t{place}\t{from} → {to}\t일감 {id}")
                }
            };
            print(out, &line, &self.masker)?;
        }
        if found.is_empty() {
            print(out, "점검 결과에 취약점이 없습니다", &self.masker)?;
        }
        Ok(())
    }
}

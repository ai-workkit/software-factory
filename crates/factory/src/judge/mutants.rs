//! 바뀐 줄의 변이 시험. 변이는 언어별 도구가 만들고 돌리며, 여기서는 그 보고서를 한 모양으로 읽는다.
//!
//! 도구가 없거나 보고서를 읽지 못했으면 통과로도 실패로도 치지 않고 「확인 못 함」으로 남긴다.

use serde_json::Value;

use super::diff::{code_spans, is_test};

/// 지시와 사유에 적는 살아남은 변이의 최대 수다.
const SHOWN: usize = 20;
/// 변이 하나를 적는 글의 상한. 글자
const WHAT_MAX: usize = 200;

/// 검증 폴더 안에서 도구가 diff를 읽고 보고서를 쓰는 폴더다. `.git` 안이라 도구가 소스로 보지 않는다.
pub const FOLDER: &str = ".git/factory";
/// `FOLDER` 안의 diff 파일 이름.
pub const DIFF_FILE: &str = "change.diff";

/// 부르는 변이 도구다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    CargoMutants,
    Gremlins,
}

impl Tool {
    pub const ALL: &[Tool] = &[Tool::CargoMutants, Tool::Gremlins];

    /// 설정에 적는 이름이자 실행 파일 이름이다.
    pub fn name(self) -> &'static str {
        match self {
            Tool::CargoMutants => "cargo-mutants",
            Tool::Gremlins => "gremlins",
        }
    }

    /// 대상 레포에 있는 도구의 설정 파일이다. 볼 파일을 뺄 수 있어서 변경에 든 것이 아니라 고치기 전의 것을 쓴다.
    pub fn settings(self) -> &'static str {
        match self {
            Tool::CargoMutants => ".cargo/mutants.toml",
            Tool::Gremlins => ".gremlins.yaml",
        }
    }

    /// 고치기 전의 설정을 `FOLDER` 안에 두는 이름이다. 없던 설정은 빈 파일로 둔다.
    pub fn settings_copy(self) -> &'static str {
        match self {
            Tool::CargoMutants => "mutants.toml",
            Tool::Gremlins => "gremlins.yaml",
        }
    }

    /// 소스에 적어 변이를 끄는 표시다. 빈칸을 뺀 글이다.
    pub fn mark(self) -> &'static str {
        match self {
            Tool::CargoMutants => "mutants::skip",
            Tool::Gremlins => "//nomutant",
        }
    }

    /// 이 도구가 변이를 만드는 파일인지다. 테스트 파일은 변이를 만들지 않는다.
    pub fn covers(self, file: &str) -> bool {
        let ending = match self {
            Tool::CargoMutants => ".rs",
            Tool::Gremlins => ".go",
        };
        file.ends_with(ending) && !is_test(file)
    }

    /// 검증 폴더에서 돌리는 셸 글이다. 도구가 없으면 127로 끝난다.
    pub fn command(self) -> String {
        let (name, settings) = (self.name(), self.settings_copy());
        let run = match self {
            // 준비 명령이 만든 파일은 gitignore에 걸리는 것이 보통인데 테스트가 그것을 쓴다
            Tool::CargoMutants => format!(
                "cargo mutants --in-diff {FOLDER}/{DIFF_FILE} --output {FOLDER} --config {FOLDER}/{settings} --gitignore=false --no-shuffle --colors never"
            ),
            // 컨테이너의 사용자와 폴더 주인이 다르면 git이 저장소를 열지 않는다
            Tool::Gremlins => format!(
                "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0='*' gremlins unleash --config {FOLDER}/{settings} --diff HEAD --output {FOLDER}/gremlins.json"
            ),
        };
        format!("command -v {name} >/dev/null 2>&1 || exit 127\n{run}")
    }

    /// 검증 폴더에서 본 보고서의 경로다.
    pub fn report(self) -> String {
        match self {
            Tool::CargoMutants => format!("{FOLDER}/mutants.out/outcomes.json"),
            Tool::Gremlins => format!("{FOLDER}/gremlins.json"),
        }
    }

    /// 종료 코드와 보고서를 읽는다. 결과를 믿을 수 없으면 그 까닭이다.
    pub fn read(self, code: i32, report: Option<&str>) -> Result<Found, String> {
        let name = self.name();
        let known = match (self, code) {
            (_, 127) => return Err(format!("{name}가 실행 환경에 없습니다")),
            (Tool::CargoMutants, 4) => {
                return Err("변이를 넣기 전의 테스트가 실패했습니다".to_string())
            }
            (Tool::Gremlins, 20) => {
                return Err("바뀐 Go 파일이 도구가 본 모듈에 없습니다".to_string())
            }
            // gremlins의 10~12는 대상 레포가 설정한 문턱을 못 넘은 것이고 보고서는 온전하다
            (Tool::CargoMutants, 0 | 2 | 3) | (Tool::Gremlins, 0 | 10 | 11 | 12 | 19) => true,
            _ => false,
        };
        if !known {
            return Err(format!("{name}가 종료 코드 {code}로 끝났습니다"));
        }
        let Some(report) = report else {
            // 바뀐 줄에 변이가 없으면 cargo-mutants는 보고서를 쓰지 않는다
            return match (self, code) {
                (Tool::CargoMutants, 0) => Ok(Found::default()),
                _ => Err(format!("{name}의 보고서가 없습니다")),
            };
        };
        let report: Value = serde_json::from_str(report)
            .map_err(|e| format!("{name}의 보고서를 읽지 못했습니다: {e}"))?;
        let found = match self {
            Tool::CargoMutants => read_cargo_mutants(&report),
            Tool::Gremlins => read_gremlins(&report),
        }
        .ok_or_else(|| format!("{name}의 보고서가 아는 모양이 아닙니다"))?;
        // cargo-mutants의 2는 살아남은 변이가 있다는 뜻이다
        if (self, code) == (Tool::CargoMutants, 2) && found.survived.is_empty() {
            return Err(format!("{name}의 종료 코드와 보고서가 다릅니다"));
        }
        Ok(found)
    }
}

/// 살아남은 변이 하나다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutant {
    pub file: String,
    pub line: u64,
    /// 무엇을 바꿨는지. 한 줄이다
    pub what: String,
}

/// 도구 하나의 결과다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub caught: usize,
    pub survived: Vec<Mutant>,
    /// 시간 초과나 도구의 오류로 가르지 못한 변이
    pub undecided: usize,
    /// 바뀌었지만 도구가 보지 않은 파일
    pub unseen: Vec<String>,
}

/// 도구들의 결과를 모은 것이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub found: Found,
    /// 확인하지 못한 까닭
    pub unknown: Vec<String>,
}

impl Report {
    pub fn unknown(why: String) -> Report {
        Report {
            unknown: vec![why],
            ..Report::default()
        }
    }

    pub fn add(&mut self, one: Result<Found, String>) {
        match one {
            Ok(one) => {
                self.found.caught += one.caught;
                self.found.undecided += one.undecided;
                self.found.survived.extend(one.survived);
                self.found.unseen.extend(one.unseen);
            }
            Err(why) => self.unknown.push(why),
        }
    }

    /// 바뀐 줄의 변이를 모두 테스트가 잡았거나 변이가 없었는지다.
    pub fn clean(&self) -> bool {
        self.found.survived.is_empty()
            && self.found.undecided == 0
            && self.found.unseen.is_empty()
            && self.unknown.is_empty()
    }

    /// 저널, 리뷰 지시, 검토 요청에 적는 한 줄이다.
    pub fn summary(&self) -> String {
        let f = &self.found;
        let mut parts = Vec::new();
        if f.caught + f.undecided + f.survived.len() > 0 {
            parts.push(format!(
                "테스트가 잡은 변이 {}개, 살아남은 변이 {}개",
                f.caught,
                f.survived.len()
            ));
        } else if self.clean() {
            parts.push("바뀐 줄에 만들 변이가 없음".into());
        }
        if f.undecided > 0 {
            parts.push(format!("확인 못 한 변이 {}개", f.undecided));
        }
        if !f.unseen.is_empty() {
            parts.push(format!("확인 못 한 파일 {}", code_spans(&f.unseen)));
        }
        if !self.unknown.is_empty() {
            parts.push(format!("확인 못 함 ({})", self.unknown.join("; ")));
        }
        format!("변이 시험: {}", parts.join(", "))
    }

    /// 살아남은 변이의 목록이다. 줄마다 `- `로 시작하므로 코드 블록을 닫지 못한다.
    pub fn survivors(&self) -> String {
        let all = &self.found.survived;
        let shown = all.iter().take(SHOWN);
        let mut lines: Vec<String> = shown
            .map(|m| format!("- {}:{} {}", m.file, m.line, m.what))
            .collect();
        if all.len() > SHOWN {
            lines.push(format!("- 그 밖에 {}개", all.len() - SHOWN));
        }
        lines.join("\n")
    }
}

/// 여러 줄이나 긴 글을 한 줄로 줄인다.
fn one_line(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    words.chars().take(WHAT_MAX).collect()
}

fn read_cargo_mutants(report: &Value) -> Option<Found> {
    let mut found = Found::default();
    for outcome in report["outcomes"].as_array()? {
        // 기준 실행은 글이고 변이는 사전이다
        let mutant = &outcome["scenario"]["Mutant"];
        if mutant.is_null() {
            continue;
        }
        match outcome["summary"].as_str()? {
            "CaughtMutant" => found.caught += 1,
            "Unviable" => {}
            "MissedMutant" => {
                let name = mutant["name"].as_str()?;
                // 이름은 `파일:줄:칸: 바꾼 것` 꼴이다
                let what = name.splitn(4, ':').nth(3).unwrap_or(name);
                found.survived.push(Mutant {
                    file: one_line(mutant["file"].as_str()?),
                    line: mutant["span"]["start"]["line"].as_u64()?,
                    what: one_line(what),
                });
            }
            _ => found.undecided += 1,
        }
    }
    Some(found)
}

fn read_gremlins(report: &Value) -> Option<Found> {
    let mut found = Found::default();
    for file in report["files"].as_array().into_iter().flatten() {
        let name = file["file_name"].as_str()?;
        for m in file["mutations"].as_array().into_iter().flatten() {
            let status = m["status"].as_str()?;
            match status {
                "KILLED" => found.caught += 1,
                "NOT VIABLE" | "EQUIVALENT" => {}
                // 표시를 새로 더한 변경은 diff에서 따로 막는다
                "SKIPPED" if matches!(m["reason"].as_str(), Some("not_in_diff" | "suppressed")) => {
                }
                "LIVED" | "NOT COVERED" => {
                    let what = match (m["original"].as_str(), m["mutated"].as_str()) {
                        (Some(old), Some(new)) => format!("`{}` → `{}`", old.trim(), new.trim()),
                        _ => m["type"].as_str()?.to_string(),
                    };
                    let reached = if status == "LIVED" {
                        ""
                    } else {
                        " (테스트가 이 줄을 지나지 않음)"
                    };
                    found.survived.push(Mutant {
                        file: one_line(name),
                        line: m["line"].as_u64()?,
                        what: one_line(&what) + reached,
                    });
                }
                _ => found.undecided += 1,
            }
        }
    }
    for file in report["diff"]["files"].as_array()? {
        let name = file["file_name"].as_str()?;
        if file["walked"] != true && Tool::Gremlins.covers(name) {
            found.unseen.push(one_line(name));
        }
    }
    Some(found)
}

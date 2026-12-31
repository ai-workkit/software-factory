//! 버전 올리기: 취약점 점검 결과에서 올릴 버전을 고르고, `go.mod`의 버전 하나만 바꾸고, 그것만 바뀌었는지 본다.
//! Go `factory`에는 없다. 점검 결과는 바깥 도구(osv-scanner의 JSON)가 낸 글이라 이름과 ID의 글자를 모두 가린 뒤에 쓴다.

use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use super::blocks::prose_lines;
use super::diff::line_edits;
use super::paths::{base, check_rule};
use super::re;
use super::spec::{is_heading, list_item};

/// 버전 올리기 일감의 제목 머리다. 이 머리로 시작하는 일감은 에이전트를 부르지 않는다.
pub const BUMP_TITLE: &str = "[버전 올리기] ";
const SECTION: &str = "## 버전 올리기";
const MANIFEST: &str = "go.mod";
const LOCK: &str = "go.sum";
/// osv-scanner가 `go.mod`의 `go` 줄을 적는 이름이다.
const STDLIB: &str = "stdlib";
const INCOMPATIBLE: &str = "+incompatible";

const MODULE_CHARS: &str = r"[A-Za-z0-9][A-Za-z0-9._~/-]*";
static MODULE: LazyLock<Regex> = LazyLock::new(|| re(&format!("^{MODULE_CHARS}$")));
static MANIFEST_PATH: LazyLock<Regex> = LazyLock::new(|| re(r"^([A-Za-z0-9._-]+/)*go\.mod$"));
static ADVISORY: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9._-]*$"));
static CHANGE_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    let version = r"v[0-9][0-9A-Za-z.+-]*";
    re(&format!(
        "^`([^`]+)`의 `({MODULE_CHARS})`: `({version})` → `({version})`$"
    ))
});

/// `go.mod` 하나에서 모듈 하나의 버전을 올리는 것이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bump {
    /// 저장소 맨 위에서부터의 `go.mod` 경로
    pub manifest: String,
    pub module: String,
    pub from: String,
    pub to: String,
}

/// 점검 결과의 패키지 하나를 읽은 것이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Raise {
        bump: Bump,
        /// 취약점의 ID
        advisories: Vec<String>,
    },
    /// 일감으로 만들지 않는다
    Skipped { what: String, why: &'static str },
}

// --- 점검 결과 ---

#[derive(Deserialize)]
struct Report {
    results: Vec<Scanned>,
}

#[derive(Deserialize)]
struct Scanned {
    source: Source,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Source {
    path: String,
}

#[derive(Deserialize)]
struct Package {
    package: Name,
    #[serde(default)]
    vulnerabilities: Vec<Vulnerability>,
}

#[derive(Deserialize)]
struct Name {
    name: String,
    #[serde(default)]
    version: String,
}

#[derive(Deserialize)]
struct Vulnerability {
    id: String,
    #[serde(default)]
    affected: Vec<Affected>,
}

#[derive(Deserialize)]
struct Affected {
    /// 커밋으로만 적은 항목에는 없을 수 있다
    package: Option<Name>,
    #[serde(default)]
    ranges: Vec<Range>,
}

#[derive(Deserialize)]
struct Range {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    events: Vec<Event>,
}

/// 하나에 하나만 적혀 있다.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Event {
    introduced: Option<String>,
    fixed: Option<String>,
    last_affected: Option<String>,
}

/// osv-scanner의 JSON(`osv-scanner scan --format json`)을 읽는다.
/// `root`는 점검한 폴더다. 점검 결과의 경로가 절대 경로면 이 폴더를 떼어 저장소 안의 경로로 만든다.
pub fn read_report(text: &str, root: &str) -> Result<Vec<Found>, String> {
    let report: Report = serde_json::from_str(text)
        .map_err(|e| format!("osv-scanner의 JSON으로 읽을 수 없습니다: {e}"))?;
    let mut found = Vec::new();
    for scanned in &report.results {
        let path = inside_root(&scanned.source.path, root)?;
        for p in &scanned.packages {
            found.extend(read_package(path, p)?);
        }
    }
    Ok(found)
}

fn inside_root<'a>(path: &'a str, root: &str) -> Result<&'a str, String> {
    if !path.starts_with('/') {
        return Ok(path);
    }
    let root = root.trim_end_matches('/');
    let inside = path.strip_prefix(root).and_then(|p| p.strip_prefix('/'));
    inside.filter(|_| !root.is_empty()).ok_or_else(|| {
        "점검 결과의 경로가 절대 경로입니다. 점검한 폴더를 -root에 적힌 그대로 주세요".to_string()
    })
}

fn read_package(path: &str, p: &Package) -> Result<Option<Found>, String> {
    if p.vulnerabilities.is_empty() {
        return Ok(None);
    }
    let name = &p.package.name;
    let skip = |why| {
        let what = format!("{path} {name} {}", p.package.version);
        // 바깥 도구가 적은 글이라 줄과 칸을 바꾸는 글자를 지운다
        let what = what.replace(char::is_control, " ");
        Ok(Some(Found::Skipped { what, why }))
    };
    if base(path) != MANIFEST {
        return skip("go.mod만 고칩니다");
    }
    if !manifest_path(path) || !MODULE.is_match(name) {
        return skip("경로나 모듈 이름에 다루지 않는 글자가 있습니다");
    }
    if name == STDLIB {
        return skip("표준 라이브러리는 go 줄의 판이라 사람이 올립니다");
    }
    let Some(now) = Version::parse(&p.package.version) else {
        return skip("지금 버전을 읽지 못했습니다");
    };
    let Some(to) = fixed_version(name, &now, &p.vulnerabilities) else {
        return skip("적힌 취약점을 모두 벗어나는 고친 버전이 없습니다");
    };
    let mut advisories: Vec<String> = Vec::new();
    for v in &p.vulnerabilities {
        if !ADVISORY.is_match(&v.id) {
            return Err("점검 결과의 취약점 ID에 다루지 않는 글자가 있습니다".into());
        }
        if !advisories.contains(&v.id) {
            advisories.push(v.id.clone());
        }
    }
    let written = |v: &str| format!("v{}", v.trim_start_matches('v'));
    let (from, mut to) = (written(&p.package.version), written(to));
    // `/vN` 없이 메이저 2를 넘은 모듈이다. 고친 버전에는 적혀 있지 않지만 `go.mod`는 붙은 것만 받는다
    if from.ends_with(INCOMPATIBLE) && !to.ends_with(INCOMPATIBLE) {
        to += INCOMPATIBLE;
    }
    Ok(Some(Found::Raise {
        bump: Bump {
            manifest: path.to_string(),
            module: name.clone(),
            from,
            to,
        },
        advisories,
    }))
}

/// `now`보다 높은 고친 버전 가운데 적힌 취약점 어느 것에도 걸리지 않는 가장 낮은 것이다.
fn fixed_version<'a>(name: &str, now: &Version, found: &'a [Vulnerability]) -> Option<&'a str> {
    let names = |a: &&Affected| a.package.as_ref().is_some_and(|p| p.name == name);
    let ranges = |v: &'a Vulnerability| {
        let mine = v.affected.iter().filter(names);
        let ranges = mine.flat_map(|a| &a.ranges);
        // 커밋으로 적은 범위다. 처음을 뜻하는 `0`이 버전으로 읽히면 모든 버전이 취약해진다
        ranges.filter(|r| r.kind != "GIT")
    };
    let all: Vec<&Range> = found.iter().flat_map(ranges).collect();
    let fixes = all.iter().flat_map(|r| &r.events);
    let fixes = fixes.filter_map(|e| e.fixed.as_deref());
    let mut fixes: Vec<(Version, &str)> = fixes
        .filter_map(|text| Some((Version::parse(text)?, text)))
        .filter(|(v, _)| v > now)
        .collect();
    fixes.sort();
    // 범위를 읽지 못한 취약점이 있으면 무엇이 그것을 벗어나는지 알 수 없다
    if found.iter().any(|v| !ranges(v).any(|r| r.covers(now))) {
        return None;
    }
    let clear = |v: &Version| !all.iter().any(|r| r.covers(v));
    fixes.into_iter().find(|(v, _)| clear(v)).map(|(_, t)| t)
}

impl Range {
    /// OSV의 판정이다: 버전 순으로 늘어놓은 사건을 `v`까지 따라간 상태다.
    fn covers(&self, v: &Version) -> bool {
        let mut events: Vec<(Version, bool, bool)> = Vec::new();
        for e in &self.events {
            let at = [(&e.introduced, true, true), (&e.fixed, false, true)];
            let last = (&e.last_affected, false, false);
            for (text, on, itself) in at.into_iter().chain([last]) {
                if let Some(at) = text.as_deref().and_then(Version::parse) {
                    events.push((at, on, itself));
                }
            }
        }
        events.sort();
        let reached = |(at, _, itself): &&(Version, bool, bool)| at < v || *itself && at == v;
        let last = events.iter().rfind(reached);
        last.is_some_and(|(_, on, _)| *on)
    }
}

/// Semantic Versioning의 차례다. `+` 뒤는 견주지 않는다.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    core: [u64; 3],
    pre: Pre,
}

/// 앞선 판이 정식 판보다 낮다.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Pre {
    Before(Vec<Part>),
    Release,
}

/// 수가 글보다 낮다.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Text(String),
}

impl Version {
    /// 적지 않은 자리는 0이다. OSV의 `0`은 모든 버전의 앞이라 `0.0.0-…`인 버전보다도 낮다.
    fn parse(text: &str) -> Option<Version> {
        if text == "0" {
            let pre = Pre::Before(Vec::new());
            return Some(Version { core: [0; 3], pre });
        }
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split('+').next()?;
        let (numbers, pre) = match text.split_once('-') {
            Some((numbers, pre)) => (numbers, Some(pre)),
            None => (text, None),
        };
        let mut core = [0; 3];
        for (i, n) in numbers.split('.').enumerate() {
            *core.get_mut(i)? = n.parse().ok()?;
        }
        let part = |p: &str| match p.parse() {
            Ok(n) => Part::Number(n),
            Err(_) => Part::Text(p.to_string()),
        };
        let pre = pre.map_or(Pre::Release, |p| {
            Pre::Before(p.split('.').map(part).collect())
        });
        Some(Version { core, pre })
    }
}

fn manifest_path(path: &str) -> bool {
    let git = path
        .split('/')
        .any(|step| step.eq_ignore_ascii_case(".git"));
    MANIFEST_PATH.is_match(path) && check_rule(path).is_ok() && !git
}

// --- 일감 ---

impl Bump {
    /// 같은 모듈의 일감이 둘 열리지 않게 버전은 적지 않는다. 창구는 끝나지 않은 같은 제목의 일감이 있으면 만들지 않는다.
    pub fn title(&self) -> String {
        let place = match self.manifest.as_str() {
            MANIFEST => String::new(),
            path => format!(" ({path})"),
        };
        format!("{BUMP_TITLE}{}{place}", self.module)
    }

    /// 일감 본문이다. `SECTION` 절을 `read_task`가 다시 읽는다.
    pub fn body(&self, branch: &str, advisories: &[String]) -> String {
        let Bump {
            manifest,
            module,
            from,
            to,
        } = self;
        let ids: String = advisories.iter().map(|id| format!("- {id}\n")).collect();
        let lock = self.lock();
        format!(
            "{branch} 브랜치의 `{manifest}`에 적힌 `{module}` `{from}`에 알려진 취약점이 있습니다.\n\n{ids}\n\
             {SECTION}\n\n- `{manifest}`의 `{module}`: `{from}` → `{to}`\n\n\
             팩토리가 이 버전만 고치고 에이전트를 부르지 않습니다. 버전 말고 다른 것이 바뀌면 올리지 않습니다.\n\n\
             ## 완료 조건\n\n- `{manifest}`의 `{module}`이 `{to}`이다\n- 검증 명령이 통과한다\n\n\
             ## 범위\n\n- 고쳐도 되는 경로: `{manifest}`, `{lock}`\n"
        )
    }

    fn lock(&self) -> String {
        let folder = self.manifest.strip_suffix(MANIFEST).unwrap_or_default();
        format!("{folder}{LOCK}")
    }
}

/// 버전 올리기 일감이 정한 것이다. 제목이 그 일감이 아니면 없음이고, 본문을 읽지 못하면 오류다.
/// 오류인 일감을 여느 일감으로 넘기면 에이전트가 고치게 되므로 부르는 쪽이 멈춘다.
pub fn read_task(title: &str, body: &str) -> Result<Option<Bump>, String> {
    if !title.starts_with(BUMP_TITLE) {
        return Ok(None);
    }
    let mut inside = false;
    let mut items = Vec::new();
    for line in prose_lines(body) {
        if is_heading(line) {
            inside = line.trim_end() == SECTION;
        } else if inside {
            items.extend(list_item(line));
        }
    }
    let [item] = items[..] else {
        return Err(format!("`{SECTION}` 절에 목록 항목 하나가 있어야 합니다."));
    };
    let read = CHANGE_ITEM.captures(item.trim_end()).map(|c| Bump {
        manifest: c[1].to_string(),
        module: c[2].to_string(),
        from: c[3].to_string(),
        to: c[4].to_string(),
    });
    let raises = |b: &Bump| {
        let versions = (Version::parse(&b.from), Version::parse(&b.to));
        manifest_path(&b.manifest) && matches!(versions, (Some(from), Some(to)) if from < to)
    };
    let read = read.filter(raises);
    read.map(Some).ok_or_else(|| {
        format!("`{SECTION}` 절의 항목은 `go.mod` 하나와 모듈 하나를 더 높은 버전으로 올리는 것이어야 합니다.")
    })
}

// --- go.mod ---

impl Bump {
    /// `go.mod`의 글에서 그 모듈의 버전만 바꾼 것이다.
    pub fn apply(&self, text: &str) -> Result<String, String> {
        let (manifest, module) = (&self.manifest, &self.module);
        let mut out = String::with_capacity(text.len());
        let (mut block, mut hits, mut other) = (String::new(), 0, None);
        for line in text.split_inclusive('\n') {
            let words = words(line);
            let statement = match words[..] {
                [word, "(", ..] if block.is_empty() => {
                    block = word.to_string();
                    out += line;
                    continue;
                }
                [")", ..] => {
                    block.clear();
                    out += line;
                    continue;
                }
                [word, ..] if block.is_empty() => word,
                _ => block.as_str(),
            };
            let names = |at: usize| words.get(at).is_some_and(|w| w == module);
            let first = usize::from(block.is_empty());
            if statement == "replace" && names(first) {
                return Err(format!(
                    "`{manifest}`의 replace가 `{module}`을 다른 것으로 바꿔 놓아 버전을 올려도 쓰이지 않습니다."
                ));
            }
            if statement != "require" || !names(first) {
                out += line;
                continue;
            }
            match self.raised(line) {
                Some(line) => {
                    out += &line;
                    hits += 1;
                }
                None => other = words.get(first + 1).map(ToString::to_string),
            }
        }
        match (hits, other) {
            (1, None) => Ok(out),
            (0, None) => Err(format!("`{manifest}`의 require에 `{module}`이 없습니다.")),
            (0, Some(have)) => Err(format!(
                "`{manifest}`의 `{module}`이 `{}`이 아니라 `{have}`입니다. 점검을 다시 돌려 주세요.",
                self.from
            )),
            _ => Err(format!("`{manifest}`의 require에 `{module}`이 여러 번 있습니다.")),
        }
    }

    /// 이 모듈의 require 줄이면 버전만 바꾼 줄이다. 빈칸과 주석은 그대로다.
    fn raised(&self, line: &str) -> Option<String> {
        let words = words(line);
        let [name, version] = words.strip_prefix(&["require"]).unwrap_or(&words)[..] else {
            return None;
        };
        if name != self.module || version != self.from {
            return None;
        }
        // 이름 안에 버전과 같은 글이 있을 수 있어 이름 뒤에서 찾는다
        let after = line.find(name)? + name.len();
        let at = after + line[after..].find(version)?;
        let rest = &line[at + version.len()..];
        Some(format!("{}{}{rest}", &line[..at], self.to))
    }

    /// 올릴 내용에 버전 말고 다른 것이 있으면 그 파일들이다.
    /// 바꿔도 되는 것은 `go.mod`의 그 줄 하나와, 준비 명령이 쓴 그대로인(`by_setup`) 같은 폴더의 `go.sum`이다.
    pub fn strays<'f>(&self, diff: &str, files: &'f [String], by_setup: &[String]) -> Vec<&'f str> {
        let lock = self.lock();
        let version_only = || {
            let edits = line_edits(diff, &self.manifest);
            matches!(edits, Some((old, new)) if matches!(
                (&old[..], &new[..]),
                ([old], [new]) if self.raised(old).as_deref() == Some(new)
            ))
        };
        let expected = |f: &&str| {
            if *f == self.manifest {
                version_only()
            } else {
                *f == lock && by_setup.contains(&lock)
            }
        };
        let files = files.iter().map(String::as_str);
        files.filter(|f| !expected(f)).collect()
    }

    /// 검토 요청 본문에 적을 글이다.
    pub fn note(&self) -> String {
        let Bump {
            manifest,
            module,
            from,
            to,
        } = self;
        format!("`{manifest}`의 `{module}`을 `{from}`에서 `{to}`로 올렸습니다. 에이전트를 부르지 않고 팩토리가 버전만 고쳤습니다.")
    }
}

/// 주석을 뺀 줄의 낱말이다.
fn words(line: &str) -> Vec<&str> {
    let code = line.split("//").next().unwrap_or_default();
    code.split_whitespace().collect()
}

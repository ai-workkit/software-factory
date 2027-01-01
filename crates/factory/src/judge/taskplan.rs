//! 여러 일감을 묶은 계획 파일의 판정. 형식의 설명은 `docs/design/plan.md`, 모양은 `docs/schema/plan.schema.json`이다.
//!
//! 완료 조건과 고쳐도 되는 경로는 일감 글의 판정(`spec`, `paths`)을 그대로 쓴다.
//! 점검의 계획(`plan`)과는 다른 것이다.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use gocompat::gofmt::quote;
use gocompat::yaml::{self, Decoder, Doc, Node};
use regex::Regex;

use super::paths::{check_rule, is_one_file, outside, overlap, Rules};
use super::spec::{allowed_path_problem, allowed_paths, criteria, pattern_problem, undecided};
use super::{blank, re};

/// 이 factory가 읽는 형식의 판.
const VERSION: i64 = 1;

/// 창구의 일감과 잇는 표시에 그대로 들어갈 수 있는 글자만 받는다.
static ID: LazyLock<Regex> = LazyLock::new(|| re("^[A-Za-z0-9][A-Za-z0-9_-]{0,59}$"));
static SHA256: LazyLock<Regex> = LazyLock::new(|| re("^[0-9a-f]{64}$"));

pub const ID_SHAPE: &str = "영어, 숫자, -, _로 60자까지이고 첫 글자는 영어나 숫자";

/// 계획의 `id`와 에이전트 이름이 될 수 있는 글인지다.
pub fn is_id(text: &str) -> bool {
    ID.is_match(text)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// 창구의 일감이 어느 계획의 것인지 가르는 이름. 일감으로 만들 때는 있어야 한다
    pub id: Option<String>,
    pub requirements: Vec<Requirement>,
    pub contracts: Vec<Contract>,
    pub tasks: Vec<PlannedTask>,
}

/// 일감들이 함께 보고 아무도 고치지 않는 파일이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contract {
    /// 저장소 맨 위에서부터의 파일 하나
    pub path: String,
    /// 계획을 정한 때의 내용. 일감으로 만들 때는 있어야 한다
    pub sha256: Option<String>,
}

/// 파일의 경로마다 지금 내용의 SHA-256이다. 파일이 없으면 빠진다.
pub type Contents = BTreeMap<String, String>;

impl Contract {
    /// 지금 내용이 고정한 값과 다른지다. 고정하지 않은 계약은 견줄 값이 없다.
    pub fn changed(&self, now: &Contents) -> bool {
        let pin = self.sha256.as_ref();
        pin.is_some_and(|pin| now.get(&self.path) != Some(pin))
    }

    /// 이 계약으로 일감을 만들거나 돌리면 안 되는 까닭이다. `at`은 `now`를 읽은 브랜치다.
    pub fn problem(&self, now: &Contents, at: &str) -> Option<String> {
        let path = quote(&self.path);
        let Some(found) = now.get(&self.path) else {
            return Some(format!("계약 파일이 {at}에 없습니다: {path}"));
        };
        let Some(pin) = &self.sha256 else {
            return Some(format!(
                "계약 파일 {path}에 sha256이 없습니다 ({at}의 지금 값 {found})"
            ));
        };
        self.changed(now).then(|| {
            format!(
                "계약 파일 {path}이 고정한 값과 다릅니다 (고정한 값 {pin}, {at}의 지금 값 {found})"
            )
        })
    }

    fn decode(d: &mut Decoder, n: &Node) -> Option<Contract> {
        let set = |c: &mut Contract, d: &mut Decoder, key: &str, v: &Node| match key {
            "path" => c.path = d.string(v).unwrap_or_default(),
            _ => c.sha256 = d.string(v),
        };
        item(d, n, "plan.contract", &["path", "sha256"], set)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub text: String,
}

/// 계획 안의 일감 하나다. 뜻은 `core::Task`와 일감 글의 것과 같다.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    pub body: String,
    /// 프로젝트 설정의 `agents`에 있는 이름. 없으면 설정의 `agent`가 구현한다
    pub agent: Option<String>,
    /// 이 계획 안의 일감 id
    pub blocked_by: Vec<String>,
    /// 맡은 요구사항의 id
    pub requirements: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub allowed_paths: Vec<String>,
}

/// 계획 파일의 글을 풀고 검사한다. 문제가 있으면 찾은 것을 모두 돌려준다.
/// YAML로 읽지 못하거나 다른 판이면 나머지 규칙을 댈 수 없어 그것만 돌려준다.
/// `agents`는 설정에 적힌 에이전트의 이름을 준다. 일감이 이름을 고른 계획에서만 부른다.
pub fn check(
    text: &str,
    agents: impl FnOnce() -> Result<BTreeSet<String>, String>,
) -> Result<Plan, Vec<String>> {
    let root = match yaml::parse(text) {
        Ok(Doc::Root(root)) => root,
        Ok(Doc::Empty) => return Err(vec!["파일이 비어 있습니다".into()]),
        Err(why) => return Err(vec![why]),
    };
    let mut d = Decoder::default();
    let (version, plan) = Plan::decode(&mut d, &root);
    if let Some(why) = d.fatal {
        return Err(vec![why]);
    }
    if let Some(other) = version.filter(|v| *v != VERSION) {
        let why = format!("version {other}를 모릅니다 (이 factory는 {VERSION}만 읽습니다)");
        return Err(vec![why]);
    }
    let mut problems = d.errors;
    if version.is_none() {
        problems.push(format!("version: {VERSION}이 없습니다"));
    }
    let chosen = plan.tasks.iter().any(|t| t.agent.is_some());
    let agents = chosen.then(agents).transpose().unwrap_or_else(|why| {
        problems.push(format!(
            "일감이 고른 에이전트를 설정에서 찾지 못합니다: {why}"
        ));
        None
    });
    plan.problems(agents.as_ref(), &mut problems);
    if problems.is_empty() {
        Ok(plan)
    } else {
        Err(problems)
    }
}

/// 목록의 원소 하나를 푼다. 값을 적지 않은 원소는 빈 것으로 남겨 빠진 키를 알린다.
fn item<T: Default>(
    d: &mut Decoder,
    n: &Node,
    name: &str,
    fields: &[&str],
    mut set: impl FnMut(&mut T, &mut Decoder, &str, &Node),
) -> Option<T> {
    let mut out = T::default();
    let read = d.structure(n, name, fields, |d, key, v| set(&mut out, d, key, v));
    (read || n.is_null()).then_some(out)
}

impl Plan {
    fn decode(d: &mut Decoder, root: &Node) -> (Option<i64>, Plan) {
        let (mut version, mut plan) = (None, Plan::default());
        let fields = ["version", "id", "requirements", "contracts", "tasks"];
        d.structure(root, "plan", &fields, |d, key, v| match key {
            "version" => version = d.int(v),
            "id" => plan.id = d.string(v),
            "requirements" => {
                let list = d.struct_list(v, "[]plan.requirement", Requirement::decode);
                plan.requirements = list.unwrap_or_default();
            }
            "contracts" => {
                let list = d.struct_list(v, "[]plan.contract", Contract::decode);
                plan.contracts = list.unwrap_or_default();
            }
            _ => {
                let list = d.struct_list(v, "[]plan.task", PlannedTask::decode);
                plan.tasks = list.unwrap_or_default();
            }
        });
        (version, plan)
    }

    /// 기다리는 일감이 늘 앞에 오는 차례다. 나머지는 적힌 차례다.
    pub fn order(&self) -> Vec<&PlannedTask> {
        let (mut ids, mut out) = (BTreeSet::new(), Vec::new());
        let next = |ids: &BTreeSet<&String>| {
            let ready = |t: &&PlannedTask| {
                !ids.contains(&t.id) && t.blocked_by.iter().all(|id| ids.contains(id))
            };
            self.tasks.iter().find(ready)
        };
        while let Some(task) = next(&ids) {
            ids.insert(&task.id);
            out.push(task);
        }
        out
    }

    /// `agents`는 설정에 적힌 에이전트의 이름이다. 없으면 이름이 있는지는 보지 않는다.
    fn problems(&self, agents: Option<&BTreeSet<String>>, out: &mut Vec<String>) {
        if let Some(id) = self.id.as_ref().filter(|id| !is_id(id)) {
            let id = quote(id);
            out.push(format!("계획의 id는 {ID_SHAPE}여야 합니다: {id}"));
        }
        for (key, empty) in [
            ("requirements", self.requirements.is_empty()),
            ("tasks", self.tasks.is_empty()),
        ] {
            if empty {
                out.push(format!("{key}가 비어 있습니다"));
            }
        }
        for (i, r) in self.requirements.iter().enumerate() {
            if !one_line(&r.text) {
                let n = i + 1;
                out.push(format!(
                    "{n}번째 요구사항의 text가 비어 있지 않은 한 줄이어야 합니다"
                ));
            }
        }
        let requirements = ids("요구사항", self.requirements.iter().map(|r| &r.id), out);
        for Contract { path, sha256 } in &self.contracts {
            let shown = quote(path);
            if !is_one_file(path) {
                out.push(format!("계약 파일은 저장소 안 파일 하나의 상대 경로여야 합니다 (glob 글자, . .. 단계 없이): {shown}"));
            }
            if sha256.as_ref().is_some_and(|pin| !SHA256.is_match(pin)) {
                out.push(format!(
                    "계약 파일의 sha256은 소문자 16진수 64자여야 합니다: {shown}"
                ));
            }
        }
        let tasks = ids("일감", self.tasks.iter().map(|t| &t.id), out);
        for (i, task) in self.tasks.iter().enumerate() {
            let who = match task.id.as_str() {
                id if is_id(id) => format!("일감 {}", quote(id)),
                _ => format!("{}번째 일감", i + 1),
            };
            task.problems(&who, out);
            for (key, what, given, known) in [
                (
                    "requirements",
                    "요구사항",
                    &task.requirements,
                    &requirements,
                ),
                ("blocked_by", "일감", &task.blocked_by, &tasks),
            ] {
                for id in given.iter().filter(|id| !known.contains_key(id.as_str())) {
                    let id = quote(id);
                    out.push(format!(
                        "{who}의 {key}에 이 계획에 없는 {what} id가 있습니다: {id}"
                    ));
                }
            }
            let paths = self.contracts.iter().map(|c| &c.path);
            for path in paths.filter(|p| task.may_write(p)) {
                let path = quote(path);
                out.push(format!(
                    "{who}의 고쳐도 되는 경로에 계약 파일이 들어 있습니다: {path}"
                ));
            }
            if let Some(name) = &task.agent {
                let shown = quote(name);
                if !is_id(name) {
                    out.push(format!("{who}의 agent는 {ID_SHAPE}여야 합니다: {shown}"));
                } else if agents.is_some_and(|known| !known.contains(name)) {
                    out.push(format!(
                        "{who}의 agent가 프로젝트 설정의 agents에 없습니다: {shown}"
                    ));
                }
            }
        }
        let taken: BTreeSet<&String> = self.tasks.iter().flat_map(|t| &t.requirements).collect();
        for (i, r) in self.requirements.iter().enumerate() {
            if requirements.get(r.id.as_str()) == Some(&i) && !taken.contains(&r.id) {
                let id = quote(&r.id);
                out.push(format!("맡은 일감이 없는 요구사항입니다: {id}"));
            }
        }
        self.order_problems(&tasks, out);
    }

    /// 순환과, 서로 기다리지 않아 차례가 정해지지 않은 일감끼리 겹치는 경로다.
    fn order_problems(&self, ids: &BTreeMap<&str, usize>, out: &mut Vec<String>) {
        let waits = self.waits(ids);
        let both = |i: usize, j: usize| waits[i].contains(&j) && waits[j].contains(&i);
        for (i, wait) in waits.iter().enumerate() {
            // 한 순환은 가장 앞의 일감에서 한 번만 알린다
            let circle: Vec<usize> = wait.iter().copied().filter(|j| both(i, *j)).collect();
            if circle.first() == Some(&i) {
                let circle: Vec<String> =
                    circle.iter().map(|j| quote(&self.tasks[*j].id)).collect();
                out.push(format!("blocked_by가 순환합니다: {}", circle.join(", ")));
            }
        }
        for (j, b) in self.tasks.iter().enumerate() {
            for (i, a) in self.tasks.iter().enumerate().take(j) {
                if waits[i].contains(&j) || waits[j].contains(&i) {
                    continue;
                }
                for (x, y) in a.shared_paths(b) {
                    let (a, b, x, y) = (quote(&a.id), quote(&b.id), quote(x), quote(y));
                    out.push(format!("서로 기다리지 않는 두 일감의 고쳐도 되는 경로가 겹칩니다: {a}의 {x}, {b}의 {y}"));
                }
            }
        }
    }

    /// 일감마다 몇 다리를 건너서든 기다리는 일감이다. 순환 위의 일감은 자신도 기다린다.
    fn waits(&self, ids: &BTreeMap<&str, usize>) -> Vec<BTreeSet<usize>> {
        let direct = |i: usize| {
            let blocked_by = self.tasks[i].blocked_by.iter();
            blocked_by.filter_map(|id| ids.get(id.as_str()).copied())
        };
        let all = |i: usize| {
            let (mut seen, mut next) = (BTreeSet::new(), Vec::from_iter(direct(i)));
            while let Some(j) = next.pop() {
                if seen.insert(j) {
                    next.extend(direct(j));
                }
            }
            seen
        };
        (0..self.tasks.len()).map(all).collect()
    }
}

impl Requirement {
    fn decode(d: &mut Decoder, n: &Node) -> Option<Requirement> {
        let set = |r: &mut Requirement, d: &mut Decoder, key: &str, v: &Node| {
            let text = d.string(v).unwrap_or_default();
            match key {
                "id" => r.id = text,
                _ => r.text = text,
            }
        };
        item(d, n, "plan.requirement", &["id", "text"], set)
    }
}

impl PlannedTask {
    fn decode(d: &mut Decoder, n: &Node) -> Option<PlannedTask> {
        let fields = [
            "id",
            "title",
            "body",
            "agent",
            "blocked_by",
            "requirements",
            "acceptance_criteria",
            "allowed_paths",
        ];
        let set = |t: &mut PlannedTask, d: &mut Decoder, key: &str, v: &Node| {
            let list = match key {
                "id" => return t.id = d.string(v).unwrap_or_default(),
                "title" => return t.title = d.string(v).unwrap_or_default(),
                "body" => return t.body = d.string(v).unwrap_or_default(),
                "agent" => return t.agent = d.string(v),
                "blocked_by" => &mut t.blocked_by,
                "requirements" => &mut t.requirements,
                "acceptance_criteria" => &mut t.acceptance_criteria,
                _ => &mut t.allowed_paths,
            };
            *list = d.strings(v).unwrap_or_default();
        };
        item(d, n, "plan.task", &fields, set)
    }

    /// 이 일감 하나만 보고 아는 문제다.
    fn problems(&self, who: &str, out: &mut Vec<String>) {
        if !one_line(&self.title) {
            out.push(format!("{who}의 title이 비어 있지 않은 한 줄이어야 합니다"));
        }
        // 본문에 적은 범위는 겹치는지 보지 않은 채 일감의 범위가 된다
        if !criteria(&self.body).is_empty()
            || !allowed_paths(&self.body).is_empty()
            || allowed_path_problem(&self.body).is_some()
        {
            out.push(format!("{who}의 body에 완료 조건이나 고쳐도 되는 경로가 있습니다 (acceptance_criteria와 allowed_paths에만 적습니다)"));
        }
        for (key, empty) in [
            ("acceptance_criteria", self.acceptance_criteria.is_empty()),
            ("allowed_paths", self.allowed_paths.is_empty()),
        ] {
            if empty {
                out.push(format!("{who}에 {key}가 없습니다"));
            }
        }
        for item in &self.acceptance_criteria {
            let shown = quote(item);
            if !one_line(item) {
                out.push(format!(
                    "{who}의 완료 조건이 비어 있지 않은 한 줄이어야 합니다: {shown}"
                ));
            }
            if undecided(item) {
                out.push(format!(
                    "{who}의 완료 조건에 미정 표시가 남아 있습니다: {shown}"
                ));
            }
        }
        for path in &self.allowed_paths {
            if let Some(why) = path_problem(path) {
                let path = quote(path);
                out.push(format!(
                    "{who}의 고쳐도 되는 경로를 읽을 수 없습니다: {path} ({why})"
                ));
            }
        }
    }

    fn may_write(&self, path: &String) -> bool {
        outside(&Rules::new(&self.allowed_paths), std::slice::from_ref(path)).is_empty()
    }

    /// 두 일감의 규칙 가운데 겹치거나, 겹치지 않는 것이 확실하지 않은 짝이다. 읽을 수 없는 규칙은 따로 알린다.
    fn shared_paths<'a>(&'a self, other: &'a PlannedTask) -> Vec<(&'a str, &'a str)> {
        let pairs = self.allowed_paths.iter().flat_map(|x| {
            other
                .allowed_paths
                .iter()
                .map(move |y| (x.as_str(), y.as_str()))
        });
        pairs.filter(|(x, y)| overlap(x, y) == Ok(true)).collect()
    }
}

/// id마다 처음 나온 자리다. 없거나 틀리거나 겹치는 id를 알린다.
fn ids<'a>(
    what: &str,
    all: impl Iterator<Item = &'a String>,
    out: &mut Vec<String>,
) -> BTreeMap<&'a str, usize> {
    let mut first = BTreeMap::new();
    for (i, id) in all.enumerate() {
        let (n, shown) = (i + 1, quote(id));
        if id.is_empty() {
            out.push(format!("{n}번째 {what}에 id가 없습니다"));
            continue;
        }
        if !ID.is_match(id) {
            out.push(format!(
                "{n}번째 {what}의 id는 {ID_SHAPE}여야 합니다: {shown}"
            ));
        }
        let at = *first.entry(id.as_str()).or_insert(i) + 1;
        if at != n {
            out.push(format!(
                "{what} id가 겹칩니다: {shown} ({at}번째와 {n}번째)"
            ));
        }
    }
    first
}

fn one_line(text: &str) -> bool {
    !blank(text) && !text.contains(['\n', '\r'])
}

/// 일감 글의 범위 절에 백틱으로 감싸 적을 수 없거나 규칙으로 읽을 수 없는 까닭이다.
fn path_problem(path: &str) -> Option<String> {
    if path.contains('`') {
        return Some("백틱이 있음".into());
    }
    pattern_problem(path).or_else(|| check_rule(path).err().map(|e| e.to_string()))
}

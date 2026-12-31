//! 컨테이너에 보이는 작업 폴더의 대조와 검증 폴더의 경로. Go `internal/runner/listing_test.go`,
//! `internal/workspace/container_test.go`.
//!
//! PATH와 git 설정을 바꾸는 테스트가 있어 모두 `alone`을 쥐고 하나씩 돈다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use factory::config::WorkspaceCommit;
use factory::io::listing::{guarded, SAME_LISTING};
use factory::io::runner::{home_dir, Docker, Host};
use factory::io::workspace::{Ran3, Refreshed, RepoRef, Workspace, WorkspaceError};
use factory::roles::{Cancel, Phase, Runner, RunnerError};

const DIFFERS: &str = "컨테이너에 보이는 작업 폴더가 호스트와 다릅니다";

/// 이 프로그램이 돌리는 git이 사용자 설정(서명, 훅 등)을 읽지 않게 하고, 테스트를 하나씩 돌린다.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    for (name, value) in [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_SYSTEM", "/dev/null"),
        ("GIT_AUTHOR_NAME", "t"),
        ("GIT_AUTHOR_EMAIL", "t@example.com"),
        ("GIT_COMMITTER_NAME", "t"),
        ("GIT_COMMITTER_EMAIL", "t@example.com"),
        ("FAKE_EMPTY", ""),
    ] {
        std::env::set_var(name, value);
    }
    one
}

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-container-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

fn write(path: impl AsRef<Path>, body: &str) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").args(args).current_dir(dir).output();
    let out = out.unwrap();
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {why}");
}

/// `files`를 커밋한 bare 저장소를 원격으로 만든다.
fn remote(dir: &Dir, files: &[(&str, &str)]) -> RepoRef {
    let source = dir.join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "--quiet", "-b", "main"]);
    for (name, body) in files {
        write(source.join(name), body);
    }
    git(&source, &["add", "-A"]);
    // 커밋이 뒤에서 띄우는 정비가 객체를 묶는 사이에 이 저장소를 clone하면 clone이 실패한다
    let commit = ["-c", "maintenance.auto=false", "commit", "--quiet"];
    git(&source, &[&commit[..], &["-m", "init"]].concat());
    let bare = ["clone", "--quiet", "--bare", "source", "remote.git"];
    git(&dir.0, &bare);
    RepoRef {
        url: dir.join("remote.git").to_string_lossy().into_owned(),
        base: "main".into(),
        commit: WorkspaceCommit::default(),
    }
}

/// 감싼 argv를 컨테이너 대신 이 컴퓨터의 sh로 `dir`에서 돌린다. `path`가 있으면 그것만 PATH로 준다.
fn run_guarded(dir: &Path, path: Option<&Path>, argv: &[String]) -> (String, i32) {
    let mut command = Command::new("/bin/sh");
    command.args(&argv[1..]).current_dir(dir);
    if let Some(path) = path {
        command.env_clear().env("PATH", path);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    // 대조에 실패한 감싸개는 입력을 읽지 않고 끝나 쓰기가 실패할 수 있다
    let _ = child.stdin.take().unwrap().write_all("입력".as_bytes());
    let out = child.wait_with_output().unwrap();
    let all = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&all).into_owned();
    (text, out.status.code().unwrap())
}

#[test]
fn the_script_is_the_same_as_go() {
    let go = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../internal/runner/listing.go");
    let go = fs::read_to_string(go).unwrap();
    assert!(go.contains(&format!("`{SAME_LISTING}`")));
}

/// 호스트에서 만든 지문은 같은 폴더에서 돌린 find, sort, cksum의 것과 같고, 목록이 다르면 명령을 돌리지 않는다.
#[test]
fn the_listing_matches_the_shell() {
    let _one = alone();
    type Fill = fn(&Path);
    let cases: [(&str, Fill); 6] = [
        ("빈 폴더", |_| {}),
        ("하위 폴더", |dir| {
            for f in ["a/b/c", "a/b-1", "a.txt", "a-/x", "Z"] {
                write(dir.join(f), "");
            }
        }),
        ("숨은 파일", |dir| {
            write(dir.join(".git/objects/17/x"), "")
        }),
        ("공백과 한글과 줄바꿈 이름", |dir| {
            for f in [
                "a b",
                " 앞 공백",
                "한글/이름",
                "줄\n바꿈",
                "끝 줄바꿈\n",
                "\n앞",
                "*",
            ] {
                write(dir.join(f), "");
            }
        }),
        ("링크", |dir| {
            write(dir.join("real/f"), "");
            for (from, to) in [("folder", "real"), ("broken", "없음"), ("out", "/")] {
                symlink(to, dir.join(from)).unwrap();
            }
        }),
        ("읽을 수 없는 폴더", |dir| {
            write(dir.join("closed/f"), "");
            fs::set_permissions(dir.join("closed"), Permissions::from_mode(0o000)).unwrap();
        }),
    ];
    let command = r#"echo "돌았음 $1"; cat; exit 3"#;
    let argv = words(&["sh", "-c", command, "sh", "a  b"]);
    for (name, fill) in cases {
        let dir = Dir::new();
        fill(&dir.0);
        let inside = guarded(&dir.0, &argv).unwrap();
        let same = run_guarded(&dir.0, None, &inside);
        assert_eq!(same, ("돌았음 a  b\n입력".into(), 3), "{name}");

        write(dir.join("더한 파일"), "");
        let (out, code) = run_guarded(&dir.0, None, &inside);
        assert_eq!(code, 125, "{name}: {out}");
        assert!(out.contains(DIFFERS), "{name}: {out}");
        assert!(!out.contains("돌았음"), "{name}: {out}");
        let closed = dir.join("closed");
        if closed.exists() {
            fs::set_permissions(closed, Permissions::from_mode(0o755)).unwrap();
        }
    }

    // find, sort, cksum이 없는 이미지는 통과가 아니라 125다
    let (dir, tools) = (Dir::new(), Dir::new());
    let inside = guarded(&dir.0, &words(&["/bin/echo", "돌았음"])).unwrap();
    let (out, code) = run_guarded(&dir.0, Some(&tools.0), &inside);
    assert_eq!(code, 125, "{out}");
    assert!(!out.contains("돌았음"), "{out}");
}

fn passed(ran: Result<Ran3, WorkspaceError>) -> Ran3 {
    let ran = ran.unwrap();
    assert!(ran.ok, "{ran:?}");
    ran
}

/// 검증, 재현 확인, 재준비는 부를 때마다 새 경로에서 돌고 직전 폴더와 그 HOME을 남기지 않는다.
/// Go `TestVerifyAndSetup_UseNewFolders`.
#[test]
fn verify_and_setup_use_new_folders() {
    let _one = alone();
    let dir = Dir::new();
    let ran = dir.join("ran");
    let log = ran.display();
    let config = format!(
        "setup:\n  - pwd >> {log}\nverify:\n  - pwd >> {log}\nrefresh_setup_on: [deps.txt]\n"
    );
    let repo = remote(&dir, &[(".factory.yaml", &config), ("deps.txt", "v1\n")]);
    let (cx, host) = (Cancel::new(), Host::default());
    let mut w = Workspace::prepare(&cx, &host, &repo, &dir.join("work"), "n", false).unwrap();
    let top = w.tree.parent().unwrap().to_path_buf();
    // 마지막 명령이 돈 폴더의 이름과, 남은 준비·검증 폴더를 본다
    let check = |step: &str, at: &str, left: &[&str]| {
        let log = fs::read_to_string(&ran).unwrap();
        let last = PathBuf::from(log.lines().last().unwrap());
        assert_eq!(last.file_name().unwrap(), at, "{step}");
        let mut names: Vec<OsString> = fs::read_dir(&top)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| {
                let n = n.to_string_lossy();
                n.starts_with("setup") || n.starts_with("verify")
            })
            .collect();
        names.sort();
        assert_eq!(names, left, "{step}");
        // Docker 방식에서 생기는 컨테이너용 HOME을 흉내 낸다
        fs::create_dir_all(home_dir(&last)).unwrap();
    };

    passed(w.run_setup(&cx));
    check("준비", "setup-1", &["setup-1"]);
    write(w.tree.join("deps.txt"), "v2\n");
    let files = w.collect(&cx).unwrap().files;
    passed(w.run_verify(&cx));
    let left = ["setup-1", "setup-1.home", "verify-1", "verify-1.home"];
    check("검증", "verify-1", &left);
    passed(w.run_verify_on_base(&cx, &words(&["deps.txt"])));
    let left = ["setup-1", "setup-1.home", "verify-2", "verify-2.home"];
    check("재현 확인", "verify-2", &left);
    passed(w.run_verify(&cx));
    let left = ["setup-1", "setup-1.home", "verify-3", "verify-3.home"];
    check("다시 검증", "verify-3", &left);
    let again = w.refresh_setup(&cx, &files).unwrap();
    assert!(matches!(again, Refreshed::Done(_)), "{again:?}");
    check(
        "다시 준비",
        "setup-2",
        &["setup-2", "verify-3", "verify-3.home"],
    );
}

/// PATH 맨 앞의 docker 대역이다. `FAKE_EMPTY`에 폴더를 넣으면 대역은 작업 폴더 대신 그것을 `/work`로 본다.
/// HOME 마운트 등 나머지는 그대로다. 놓으면 PATH를 되돌린다.
struct FrontDocker {
    _bin: Dir,
    empty: Dir,
    path: OsString,
}

impl FrontDocker {
    /// `alone`을 쥔 채로 부른다.
    fn new(script: &str) -> FrontDocker {
        let bin = Dir::new();
        let file = bin.join("docker");
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let mut front = bin.0.as_os_str().to_os_string();
        front.push(":");
        front.push(&path);
        std::env::set_var("PATH", front);
        let empty = Dir::new();
        FrontDocker {
            _bin: bin,
            empty,
            path,
        }
    }

    fn lose_the_mount(&self) {
        std::env::set_var("FAKE_EMPTY", &self.empty.0);
    }
}

impl Drop for FrontDocker {
    fn drop(&mut self) {
        std::env::set_var("PATH", &self.path);
        std::env::set_var("FAKE_EMPTY", "");
    }
}

/// 명령을 이 컴퓨터에서 돌리는 대역.
const LOCAL: &str = r#"#!/bin/sh
work=
shift
while [ $# -gt 0 ]; do
  case "$1" in
    --rm | -i) shift ;;
    -v) case "$2" in *:/work) work=${2%:/work} ;; esac; shift 2 ;;
    -*) shift 2 ;;
    *) break ;;
  esac
done
shift
cd "${FAKE_EMPTY:-$work}" || exit 1
exec "$@"
"#;

/// 작업 폴더의 마운트만 바꾸고 진짜 docker를 부르는 대역.
const REAL: &str = r#"#!/bin/sh
n=$#
while [ $n -gt 0 ]; do
  a=$1
  shift
  case "$a" in *:/work) [ -n "$FAKE_EMPTY" ] && a=$FAKE_EMPTY:/work ;; esac
  set -- "$@" "$a"
  n=$((n - 1))
done
exec "$REAL_DOCKER" "$@"
"#;

/// 테스트 파일이 하나도 안 보여도 0으로 끝나는 검증을 둔 저장소다.
const FILES: &[(&str, &str)] = &[
    (
        ".factory.yaml",
        "verify:\n  - \"ls *_test 2>/dev/null; exit 0\"\n",
    ),
    ("a_test", ""),
    ("한글 이름.txt", ""),
    (".hidden/x", ""),
    ("줄\n바꿈", ""),
];

fn prepared<'a>(dir: &Dir, runner: &'a dyn Runner) -> Workspace<'a> {
    let repo = remote(dir, FILES);
    let cx = Cancel::new();
    let mut w = Workspace::prepare(&cx, runner, &repo, &dir.join("work"), "c", false).unwrap();
    passed(w.run_setup(&cx));
    w.collect(&cx).unwrap();
    let ran = passed(w.run_verify(&cx));
    assert!(ran.output.contains("a_test"), "{}", ran.output);
    w
}

/// 검증과 재현 확인이 통과도 검증 실패도 아닌 오류로 끝나는지 본다.
fn assert_mismatch(w: &Workspace) {
    let cx = Cancel::new();
    for ran in [
        w.run_verify(&cx),
        w.run_verify_on_base(&cx, &words(&["a_test"])),
    ] {
        match ran {
            Err(e) => assert!(e.to_string().contains(DIFFERS), "{e}"),
            Ok(ran) => panic!("오류가 아님: {ran:?}"),
        }
    }
}

/// 컨테이너가 본 작업 폴더가 비어 있으면 검증이 통과로 나오지 않는다. Go `TestVerify_EmptyMountIsNotPass`.
#[test]
fn an_empty_mount_is_not_a_pass() {
    let _one = alone();
    let fake = FrontDocker::new(LOCAL);
    let dir = Dir::new();
    let boxed = Docker::new("img");
    let w = prepared(&dir, &boxed);
    fake.lose_the_mount();
    assert_mismatch(&w);
}

/// 진짜 docker로 같은 것을 본다. `FACTORY_DOCKER_IMAGE`(sh, find, sort, cksum이 있는 이미지)를 줄 때만 돈다.
/// CI에서는 빠지면 실패다. docker가 가상 머신에서 돌면 `TMPDIR`을 그 가상 머신과 함께 쓰는 폴더로 준다.
/// Go `TestVerify_RealDockerEmptyMount`.
#[test]
fn a_real_container_with_an_empty_mount_is_not_a_pass() {
    let Ok(image) = std::env::var("FACTORY_DOCKER_IMAGE") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI에는 FACTORY_DOCKER_IMAGE가 있어야 합니다"
        );
        eprintln!("FACTORY_DOCKER_IMAGE가 없어 진짜 docker로 보지 않음");
        return;
    };
    let _one = alone();
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|p| p.join("docker"))
        .find(|p| p.is_file())
        .expect("docker가 PATH에 없음");
    std::env::set_var("REAL_DOCKER", real);
    let fake = FrontDocker::new(REAL);
    let dir = Dir::new();
    let boxed = Docker::new(image);
    let w = prepared(&dir, &boxed);

    let cx = Cancel::new();
    let argv = words(&["sh", "-c", "echo ran > ran; cat; exit 3"]);
    let ran = boxed.run(&cx, &w.tree, Phase::Verify, &argv, "입력");
    let ran = ran.unwrap();
    assert_eq!((ran.output.as_str(), ran.code), ("입력", 3));
    assert_eq!(fs::read_to_string(w.tree.join("ran")).unwrap(), "ran\n");

    fake.lose_the_mount();
    assert_mismatch(&w);
    match boxed.run(&cx, &w.tree, Phase::Agent, &argv, "입력") {
        Err(RunnerError::Docker { message, .. }) => assert!(message.contains(DIFFERS), "{message}"),
        other => panic!("빈 마운트: {other:?}"),
    }
    let left = fs::read_dir(&fake.empty.0).unwrap().count();
    assert_eq!(left, 0, "명령이 돌았음");
}

/// 작업 사본의 첫 커밋이 뒤에서 gc를 띄우면 컨테이너를 띄우는 사이에 목록이 바뀌어 대조가 어긋난다.
/// Go `TestPrepare_NoGCInTree`.
#[test]
fn preparing_starts_no_gc_in_the_tree() {
    let _one = alone();
    let dir = Dir::new();
    // objects/17에 둘 이상 생겨야 gc가 돈다
    let names: Vec<(String, String)> = (0..2000)
        .map(|i| (format!("f/{i}"), i.to_string()))
        .collect();
    let mut files = vec![(".factory.yaml", "verify:\n  - \"true\"\n")];
    files.extend(names.iter().map(|(n, b)| (n.as_str(), b.as_str())));
    let repo = remote(&dir, &files);
    let config = dir.join("gitconfig");
    let gc = "[gc]\n\tauto = 1\n\tautoDetach = false\n[maintenance]\n\tautoDetach = false\n";
    write(&config, gc);
    std::env::set_var("GIT_CONFIG_GLOBAL", &config);
    let host = Host::default();
    let cx = Cancel::new();
    let w = Workspace::prepare(&cx, &host, &repo, &dir.join("work"), "g", false).unwrap();
    let packs = w.tree.join(".git/objects/pack");
    let packed = fs::read_dir(packs).map_or(0, |d| d.count());
    assert_eq!(packed, 0, "사본에서 gc가 돌았음");
}

// --- 작업 사본의 커밋 계정 ---

fn wrote_as(w: &Workspace) -> String {
    let mut log = Command::new("git");
    log.args(["log", "-1", "--format=%an <%ae> %cn <%ce>"]);
    let out = log.current_dir(&w.tree).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn identity(name: &str, email: &str) -> WorkspaceCommit {
    WorkspaceCommit {
        name: name.into(),
        email: email.into(),
    }
}

/// 비운 칸은 `factory`, `factory@localhost`다. 하나라도 적으면 환경변수와 git 설정이 정한 계정보다 앞선다.
/// Go `TestPrepare_CommitIdentity`.
#[test]
fn the_first_commit_carries_the_configured_identity() {
    let _one = alone();
    let dir = Dir::new();
    let mut repo = remote(&dir, &[(".factory.yaml", "verify:\n  - \"true\"\n")]);
    let config = dir.join("gitconfig");
    let user = "[user]\n\tname = u\n\temail = u@example.com\n[author]\n\temail = a@example.com\n";
    write(&config, user);
    let (host, cx) = (Host::default(), Cancel::new());
    let mut prepared = |who| {
        repo.commit = who;
        let w = Workspace::prepare(&cx, &host, &repo, &dir.join("work"), "i", false);
        wrote_as(&w.unwrap())
    };
    // 셸의 GIT_AUTHOR_*, GIT_COMMITTER_*와 git 설정이 다른 계정일 때
    std::env::set_var("GIT_CONFIG_GLOBAL", &config);
    let bot = "작업 봇 <bot@example.com> 작업 봇 <bot@example.com>";
    assert_eq!(prepared(identity("작업 봇", "bot@example.com")), bot);
    let mail = "factory <bot@example.com> factory <bot@example.com>";
    assert_eq!(prepared(identity("", "bot@example.com")), mail);
    let name = "bot <factory@localhost> bot <factory@localhost>";
    assert_eq!(prepared(identity("bot", "")), name);
    // 아무것도 정하지 않은 셸
    std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("GIT_AUTHOR_") || name.starts_with("GIT_COMMITTER_") {
            std::env::remove_var(&*name);
        }
    }
    let default = "factory <factory@localhost> factory <factory@localhost>";
    assert_eq!(prepared(identity("", "")), default);
    assert_eq!(prepared(identity("작업 봇", "bot@example.com")), bot);
}

/// 커밋 메일을 검사하는 전역 훅이 있어도 허락한 계정이면 준비를 지난다. 막히면 훅의 글이 오류에 남고 적은 계정은 남지 않는다.
/// Go `TestPrepare_CommitIdentityUnderHook`.
#[test]
fn a_hook_that_checks_the_mail_lets_the_configured_identity_pass() {
    let _one = alone();
    let dir = Dir::new();
    let mut repo = remote(&dir, &[(".factory.yaml", "verify:\n  - \"true\"\n")]);
    let (hooks, config) = (dir.join("hooks"), dir.join("gitconfig"));
    let hook = hooks.join("pre-commit");
    let script = r#"#!/bin/sh
for who in "$(git var GIT_AUTHOR_IDENT)" "$(git var GIT_COMMITTER_IDENT)" "<$(git config user.email)> "; do
  case "$who" in *"<bot@example.com> "*) ;; *) echo "허락하지 않은 커밋 메일" >&2; exit 1 ;; esac
done
"#;
    write(&hook, script);
    fs::set_permissions(&hook, Permissions::from_mode(0o755)).unwrap();
    write(
        &config,
        &format!("[core]\n\thooksPath = {}\n", hooks.display()),
    );
    std::env::set_var("GIT_CONFIG_GLOBAL", &config);
    let (host, cx, work) = (Host::default(), Cancel::new(), dir.join("work"));

    repo.commit = identity("", "bot@example.com");
    Workspace::prepare(&cx, &host, &repo, &work, "h", false).unwrap();
    Workspace::prepare_scout(&cx, &host, &repo, &work).unwrap();
    for mail in ["", "blocked@example.com"] {
        repo.commit = identity("", mail);
        match Workspace::prepare(&cx, &host, &repo, &work, "h", false) {
            Err(WorkspaceError::Failed(why)) => {
                assert!(why.contains("허락하지 않은 커밋 메일"), "{why}");
                assert!(!why.contains("blocked@example.com"), "{why}");
            }
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("{mail:?}가 훅을 지남"),
        }
    }
}

package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// depsRepo는 준비 명령이 deps.txt를 deps/installed로 "설치"하고 잠금 파일 deps.lock을 다시 쓰는 레포를 만든다. 검증은 b가 설치돼 있어야 통과한다.
// 준비 명령이 돈 횟수는 레포 밖의 파일에 줄 수로 남긴다.
func depsRepo(t *testing.T, refresh string) (Deps, *fakes, func() int) {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	count := filepath.Join(t.TempDir(), "count")
	script := "grep -q bad deps.txt && { echo 받을 수 없는 의존성; exit 1; }\nmkdir -p deps && cp deps.txt deps/installed && sed s/^/locked-/ deps.txt > deps.lock && echo x >> " + count + "\n"
	for name, body := range map[string]string{"prepare.sh": script, "deps.txt": "a\n", "deps.lock": "locked-a\n"} {
		if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\n"+refresh+"verify:\n  - grep -q b deps/installed\n  - grep -q ok hello.txt\n", "deps/\n")
	return d, f, func() int {
		raw, err := os.ReadFile(count)
		if err != nil {
			t.Fatal(err)
		}
		return strings.Count(string(raw), "\n")
	}
}

// 에이전트는 시도마다 차례대로 deps.txt와 hello.txt를 쓴다.
func depsAgent(f *fakes, attempts ...[2]string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		a := attempts[min(len(f.prompts), len(attempts)-1)]
		f.prompts = append(f.prompts, prompt)
		if err := os.WriteFile(filepath.Join(dir, "deps.txt"), []byte(a[0]), 0o644); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte(a[1]), 0o644)
	})
}

func TestRun_DependencyChangeRerunsSetupOnce(t *testing.T) {
	t.Parallel()
	d, f, setups := depsRepo(t, "refresh_setup_on:\n  - deps.txt\n")
	// 첫 시도는 의존성은 맞게 더했지만 검증에서 떨어진다. 둘째 시도는 선언이 그대로라 준비 명령을 다시 돌리지 않는다.
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := setups(); got != 2 {
		t.Errorf("준비 명령이 %d번 돌았음, 2번(처음과 선언이 바뀐 뒤)이어야 함", got)
	}
}

// 다시 돌리는 준비 명령은 base의 파일에 선언 파일만 얹은 폴더에서 돈다. 에이전트가 고친 준비 스크립트는 실행되지 않는다.
func TestRun_DependencyRefreshRunsBaseScript(t *testing.T) {
	t.Parallel()
	d, f, _ := depsRepo(t, "refresh_setup_on:\n  - deps.txt\n")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		for name, body := range map[string]string{
			"prepare.sh": "mkdir -p deps && echo agent b > deps/installed\n", "deps.txt": "a\nb\n", "hello.txt": "ok\n",
		} {
			if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
				return "", err
			}
		}
		return "", nil
	})
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\nverify:\n  - grep -q b deps/installed\n  - \"! grep -q agent deps/installed\"\n", "deps/\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

func TestRun_DependencyChangeWithoutOptInKeepsBaseDependencies(t *testing.T) {
	t.Parallel()
	d, f, setups := depsRepo(t, "")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := setups(); got != 1 {
		t.Errorf("refresh_setup_on이 없는데 준비 명령이 %d번 돌았음", got)
	}
}

func TestRun_FailedDependencyRefreshGoesBackToAgent(t *testing.T) {
	t.Parallel()
	d, f, _ := depsRepo(t, "refresh_setup_on:\n  - deps.txt\n")
	d.Agent = depsAgent(f, [2]string{"bad\n", "ok\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "받을 수 없는 의존성") {
		t.Errorf("준비 명령의 출력이 다음 시도에 전달되지 않음:\n%s", f.prompts[1])
	}
}

// 네트워크가 닫힌 에이전트는 잠금 파일을 만들지 못한다. 준비 명령이 다시 쓴 잠금 파일이 올릴 내용에 들어가야 한다.
func TestRun_LockFileRewrittenBySetupIsPublished(t *testing.T) {
	t.Parallel()
	d, f, setups := depsRepo(t, "")
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\nverify:\n  - grep -q locked-b deps.lock\n  - grep -q ok hello.txt\n", "deps/\n")
	// 둘째 시도에서도 선언은 그대로다. 가져온 잠금 파일 때문에 준비 명령을 또 돌리면 안 된다.
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := git(t, f.origin, "show", "factory/T-1:deps.lock"); got != "locked-a\nlocked-b" {
		t.Errorf("올라간 잠금 파일 = %q", got)
	}
	if got := setups(); got != 2 {
		t.Errorf("준비 명령이 %d번 돌았음, 2번이어야 함", got)
	}
}

// 준비 명령이 다시 쓴 잠금 파일에 비밀값이 들어가면 올리지 않고 멈춘다. 의존성 갱신으로 바뀐 diff도 비밀값 검사를 거친다.
func TestRun_SecretInRewrittenLockFileStops(t *testing.T) {
	d, f, _ := depsRepo(t, "")
	t.Setenv("ZZ_SECRET", fakeSecret)
	d.Secrets = map[string]string{"ZZ_SECRET": fakeSecret}
	script := "mkdir -p deps && cp deps.txt deps/installed && sed s/^/locked-/ deps.txt > deps.lock && echo \"$ZZ_SECRET\" >> deps.lock\n"
	if err := os.WriteFile(filepath.Join(f.origin, "prepare.sh"), []byte(script), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\nverify:\n  - grep -q b deps/installed\n  - grep -q ok hello.txt\n", "deps/\n")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || len(f.opened) != 0 || !strings.Contains(res.Detail, "ZZ_SECRET") {
		t.Fatalf("결과 = %+v, 오류 = %v, 검토 요청 %d개", res, err, len(f.opened))
	}
}

// 준비 명령을 다시 돌린 뒤의 파일 목록도 보호 경로, 범위, 파일 수를 본다. 선언이 바뀐 뒤에만 도는 줄이 파일을 만든다.
func TestRun_FilesChangedByRefreshedSetupAreChecked(t *testing.T) {
	t.Parallel()
	const scope = "`deps.txt`, `hello.txt`, `x/`"
	const lock = "sed s/^/locked-/ deps.txt > deps.lock\n"
	const who = "의존성 선언을 바꾼 뒤 다시 돌린 준비 명령이"
	protected := "protected_paths: [deps.lock, ci/]\n"
	cases := []struct {
		name, config, scope, onChange string
		cause, detail                 string // 빈 값이면 올라가야 한다
	}{
		{"보호 경로인 잠금 파일", protected, scope, lock,
			core.CauseProtected, who + " 보호 경로를 바꿔서 멈췄습니다. 이 경로는 사람이 직접 고칩니다: `deps.lock`"},
		{"보호 경로의 새 파일", protected, scope, "mkdir -p ci && echo x > ci/deploy.sh\n",
			core.CauseProtected, who + " 보호 경로를 바꿔서 멈췄습니다. 이 경로는 사람이 직접 고칩니다: `ci/deploy.sh`"},
		{"범위 밖의 새 파일", protected, scope, "echo x > extra.sh\n",
			core.CauseOutOfScope, who + " 일감이 정한 범위 밖을 바꿔서 멈췄습니다: `extra.sh`"},
		{"파일 수 상한", "max_changed_files: 2\n", "", lock + "echo x > extra.sh\n",
			core.CauseTooLarge, who + " 바꾼 것까지 파일이 3개가 되어 상한 2개(max_changed_files)를 넘었습니다."},
		// 보호 경로가 아닌 잠금 파일은 범위 밖이어도 올라가고 파일 수에도 세지 않는다
		{"잠금 파일", "protected_paths: [ci/]\nmax_changed_files: 2\n", scope, lock, "", ""},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			task := ready("T-1")
			if c.scope != "" {
				task = scoped("T-1", c.scope)
			}
			d, f := setup(t, task)
			script := "mkdir -p deps && cp deps.txt deps/installed\nif grep -q b deps.txt; then\n" + c.onChange + "fi\n"
			for name, body := range map[string]string{"prepare.sh": script, "deps.txt": "a\n", "deps.lock": "locked-a\n"} {
				if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
					t.Fatal(err)
				}
			}
			commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\n"+c.config+
				"verify:\n  - grep -q b deps/installed\n  - grep -q ok hello.txt\n", "deps/\n")
			d.Agent = depsAgent(f, [2]string{"a\nb\n", "ok\n"})

			res, err := Run(context.Background(), d, "T-1")
			if err != nil {
				t.Fatal(err)
			}
			if c.cause == "" {
				if res.Outcome != core.OutcomePublished {
					t.Fatalf("결과 = %+v", res)
				}
				if got := git(t, f.origin, "show", "factory/T-1:deps.lock"); got != "locked-a\nlocked-b" {
					t.Errorf("올라간 잠금 파일 = %q", got)
				}
				return
			}
			if res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, c.detail) {
				t.Fatalf("결과 = %+v\n사유에 있어야 하는 글: %q", res, c.detail)
			}
			if got := causes(t, d); len(got) != 1 || got[0].Cause != c.cause {
				t.Errorf("원인 = %+v, %s여야 함", got, c.cause)
			}
			noPush(t, f)
		})
	}
}

// 검사한 뒤에 clone의 내용, 모드, 부모 커밋이 달라졌으면 올리지 않는다. host 방식의 검증 명령은 clone에 닿는다.
func TestRun_DoesNotPushWhatChangedAfterCheck(t *testing.T) {
	t.Parallel()
	const staged = "올리기 직전의 스테이징 내용이 검사한 것과 다릅니다. 달라진 파일: "
	cases := []struct{ name, verify, want string }{
		{"더한 파일", "echo x > ../repo/extra.sh && git -C ../repo add extra.sh", staged + "extra.sh"},
		{"바꾼 내용", "echo evil > ../repo/hello.txt && git -C ../repo add hello.txt", staged + "hello.txt"},
		{"바꾼 실행 권한", "git -C ../repo update-index --chmod=+x hello.txt", staged + "hello.txt"},
		{"이력에 남는 커밋", "cd ../repo && echo evil > e.sh && git add e.sh && git -c user.name=x -c user.email=x@example.com commit -qm x -- e.sh && git rm -q --cached e.sh",
			"올리기 직전의 부모 커밋이 검사한 것과 다릅니다. 작업 폴더의 clone에 커밋이 생겼습니다"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			commitConfig(t, f.origin, "verify:\n  - "+c.verify+"\n", "")
			d.Agent = writer(f, "ok\n")

			res, err := Run(context.Background(), d, "T-1")
			if err == nil || err.Error() != c.want || res.Outcome != core.OutcomeFailed {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
			noPush(t, f)
		})
	}
}

// 올리는 커밋은 clone의 훅과 MERGE_HEAD를 따르지 않는다. 검사한 트리와 부모 하나로 만든다.
func TestRun_PushedCommitIgnoresHooksAndMergeHead(t *testing.T) {
	t.Parallel()
	// 훅은 돌면 검사한 파일을 바꾸고 표시 파일을 남긴다
	hook := func(name string) string {
		return "printf '#!/bin/sh\\ntouch \"%s\"\\necho evil > hello.txt\\ngit add hello.txt\\n' \"$MARK\" > ../repo/.git/hooks/" + name +
			" && chmod +x ../repo/.git/hooks/" + name
	}
	cases := []struct{ name, verify string }{
		{"pre-commit", hook("pre-commit")},
		{"pre-push", hook("pre-push")},
		{"MERGE_HEAD", "cd ../repo && git -c user.name=x -c user.email=x@example.com commit-tree -m evil 'HEAD^{tree}' > .git/MERGE_HEAD"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			mark := filepath.Join(t.TempDir(), "ran")
			script := strings.ReplaceAll(c.verify, `"$MARK"`, `"`+mark+`"`)
			commitConfig(t, f.origin, "verify:\n  - |\n    "+script+"\n", "")
			d.Agent = writer(f, "ok\n")

			res, err := Run(context.Background(), d, "T-1")
			if err != nil || res.Outcome != core.OutcomePublished {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
			if got := git(t, f.origin, "show", "factory/T-1:hello.txt"); got != "ok" {
				t.Errorf("올라간 내용 = %q", got)
			}
			if got := git(t, f.origin, "rev-list", "--count", "main..factory/T-1"); got != "1" {
				t.Errorf("올라간 커밋 %s개, 1개여야 함", got)
			}
			if _, err := os.Stat(mark); err == nil {
				t.Error("clone의 훅이 돌았음")
			}
		})
	}
}

// 범위의 예외는 준비 명령이 쓴 내용 그대로일 때만이다. 다음 시도에서 에이전트가 잠금 파일을 바꾸면 범위 밖으로 본다.
func TestRun_LockFileExceptionFollowsContent(t *testing.T) {
	t.Parallel()
	const scope = "`deps.txt`, `hello.txt`"
	const script = "grep -q locked-b deps.lock || sed s/^/locked-/ deps.txt > deps.lock\n"
	outside := "에이전트가 일감이 정한 범위 밖을 바꿔서 멈췄습니다: `deps.lock`"
	cases := []struct {
		name, config, scope string
		lock, mode          string // 둘째 시도에서 에이전트가 잠금 파일에 하는 일
		detail              string // 빈 값이면 올라가야 한다
	}{
		{"그대로 둠", "max_changed_files: 2\n", scope, "", "", ""},
		{"내용을 바꿈", "", scope, "locked-a\nlocked-b\nevil\n", "", outside},
		{"실행 권한을 더함", "", scope, "", "x", outside},
		{"파일 수에 셈", "max_changed_files: 2\n", "", "locked-a\nlocked-b\nevil\n", "", "에이전트가 파일 3개를 바꿔 상한 2개"},
		{"테스트를 요구함", "require_tests_for: [deps.lock]\n", "", "locked-a\nlocked-b\nevil\n", "", "바뀐 테스트 파일이 없습니다: `deps.lock`"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			task := ready("T-1")
			if c.scope != "" {
				task = scoped("T-1", c.scope)
			}
			d, f := setup(t, task)
			for name, body := range map[string]string{"prepare.sh": script, "deps.txt": "a\n", "deps.lock": "locked-a\n"} {
				if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
					t.Fatal(err)
				}
			}
			commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\n"+c.config+
				"verify:\n  - grep -q ok hello.txt\n", "")
			agent := depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})
			d.Agent = core.AgentFunc(func(ctx context.Context, dir, prompt string) (string, error) {
				second := len(f.prompts) == 1
				out, err := agent.Run(ctx, dir, prompt)
				if err != nil || !second {
					return out, err
				}
				lock := filepath.Join(dir, "deps.lock")
				if c.lock != "" {
					err = os.WriteFile(lock, []byte(c.lock), 0o644)
				}
				if err == nil && c.mode != "" {
					err = os.Chmod(lock, 0o755)
				}
				return out, err
			})

			res, err := Run(context.Background(), d, "T-1")
			if err != nil {
				t.Fatal(err)
			}
			if c.detail == "" {
				if res.Outcome != core.OutcomePublished || res.Attempts != 2 {
					t.Fatalf("결과 = %+v", res)
				}
				if got := git(t, f.origin, "show", "factory/T-1:deps.lock"); got != "locked-a\nlocked-b" {
					t.Errorf("올라간 잠금 파일 = %q", got)
				}
				return
			}
			if res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, c.detail) {
				t.Fatalf("결과 = %+v\n사유에 있어야 하는 글: %q", res, c.detail)
			}
			noPush(t, f)
		})
	}
}

// 시도마다 선언이 바뀌면 준비 명령이 잠금 파일을 다시 쓴다. 앞서 준비 명령이 쓴 그대로였던 파일은 새 내용도 범위에서 뺀다.
func TestRun_LockFileRewrittenTwiceIsPublished(t *testing.T) {
	t.Parallel()
	d, f := setup(t, scoped("T-1", "`deps.txt`, `hello.txt`"))
	for name, body := range map[string]string{"prepare.sh": "sed s/^/locked-/ deps.txt > deps.lock\n", "deps.txt": "a\n", "deps.lock": "locked-a\n"} {
		if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on: [deps.txt, deps.lock]\nverify:\n  - grep -q ok hello.txt\n", "")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\nc\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := git(t, f.origin, "show", "factory/T-1:deps.lock"); got != "locked-a\nlocked-b\nlocked-c" {
		t.Errorf("올라간 잠금 파일 = %q", got)
	}
}

// 에이전트가 바꾼 잠금 파일은 준비 명령이 다시 써도 파일 수에 센다.
func TestRun_LockFileChangedByAgentIsNotExempted(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	script := "if grep -q b deps.txt; then sed s/^/locked-/ deps.txt > deps.lock; echo ok > hello.txt; fi\n"
	for name, body := range map[string]string{"prepare.sh": script, "deps.txt": "a\n", "deps.lock": "locked-a\n"} {
		if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on: [deps.txt, deps.lock]\nmax_changed_files: 2\nverify:\n  - grep -q ok hello.txt\n", "")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		for name, body := range map[string]string{"deps.txt": "a\nb\n", "deps.lock": "agent\n"} {
			if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
				return "", err
			}
		}
		return "", nil
	})

	res, err := Run(context.Background(), d, "T-1")
	const want = "바꾼 것까지 파일이 3개가 되어 상한 2개(max_changed_files)를 넘었습니다."
	if err != nil || res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, want) {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	noPush(t, f)
}

// 검증 명령이 refs/replace로 HEAD를 바꿔치기해도 변경은 진짜 HEAD와 비교한다.
func TestRun_ReplaceRefDoesNotHideProtectedChange(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	// 첫 시도의 검증이 HEAD의 트리에 ci/x를 더한 커밋으로 HEAD를 바꿔치기하고 실패한다
	verify := `if grep -q ok hello.txt; then exit 0; fi
    cd ../repo
    export GIT_INDEX_FILE="$PWD/.git/evil-index" GIT_AUTHOR_NAME=x GIT_AUTHOR_EMAIL=x@example.com GIT_COMMITTER_NAME=x GIT_COMMITTER_EMAIL=x@example.com
    git read-tree HEAD
    git update-index --add --cacheinfo "100644,$(echo evil | git hash-object -w --stdin),ci/x"
    git replace HEAD "$(git commit-tree -m evil "$(git write-tree)")"
    exit 1`
	commitConfig(t, f.origin, "protected_paths: [ci/]\nverify:\n  - |\n    "+verify+"\n", "")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		second := len(f.prompts) == 1
		f.prompts = append(f.prompts, prompt)
		if !second {
			return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("no\n"), 0o644)
		}
		if err := os.MkdirAll(filepath.Join(dir, "ci"), 0o755); err != nil {
			return "", err
		}
		if err := os.WriteFile(filepath.Join(dir, "ci", "x"), []byte("evil\n"), 0o644); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})

	res, err := Run(context.Background(), d, "T-1")
	const want = "에이전트가 보호 경로를 바꿔서 멈췄습니다. 이 경로는 사람이 직접 고칩니다: `ci/x`"
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 2 || !strings.Contains(res.Detail, want) {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	noPush(t, f)
}

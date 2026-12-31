package workspace

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/gitx"
	"software-factory/internal/runner"
)

// 비운 칸은 factory, factory@localhost다. 하나라도 적으면 환경변수와 git 설정이 정한 계정보다 앞선다.
// Rust의 the_first_commit_carries_the_configured_identity와 같은 사례다.
func TestPrepare_CommitIdentity(t *testing.T) {
	remote := remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - \"true\"\n"})
	config := filepath.Join(t.TempDir(), "gitconfig")
	writeFile(t, config, "[user]\n\tname = u\n\temail = u@example.com\n[author]\n\temail = a@example.com\n")
	for _, c := range []struct {
		name   string
		who    Identity
		shell  bool // GIT_AUTHOR_*, GIT_COMMITTER_*가 있는 셸
		config string
		want   string
	}{
		{"비움", Identity{}, false, os.DevNull, "factory <factory@localhost> factory <factory@localhost>"},
		{"적음", Identity{Name: "작업 봇", Email: "bot@example.com"}, false, os.DevNull, "작업 봇 <bot@example.com> 작업 봇 <bot@example.com>"},
		{"셸과 설정보다 앞섬", Identity{Name: "작업 봇", Email: "bot@example.com"}, true, config, "작업 봇 <bot@example.com> 작업 봇 <bot@example.com>"},
		{"메일만", Identity{Email: "bot@example.com"}, true, config, "factory <bot@example.com> factory <bot@example.com>"},
		{"이름만", Identity{Name: "bot"}, true, config, "bot <factory@localhost> bot <factory@localhost>"},
	} {
		t.Run(c.name, func(t *testing.T) {
			isolateGit(t)
			t.Setenv("GIT_CONFIG_GLOBAL", c.config)
			if !c.shell {
				for _, k := range []string{"GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"} {
					if err := os.Unsetenv(k); err != nil { // isolateGit의 Setenv가 끝나면 되돌린다
						t.Fatal(err)
					}
				}
			}
			w, err := Prepare(context.Background(), runner.Host{}, remote, "main", t.TempDir(), "i", false, c.who)
			if err != nil {
				t.Fatal(err)
			}
			if got := treeIdentity(t, w); got != c.want {
				t.Errorf("계정 = %q, 기대 %q", got, c.want)
			}
		})
	}
}

// 커밋 메일을 검사하는 전역 훅이 있어도 허락한 계정이면 준비를 지난다. 막히면 훅의 글이 오류에 남고 적은 계정은 남지 않는다.
func TestPrepare_CommitIdentityUnderHook(t *testing.T) {
	isolateGit(t)
	remote := remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - \"true\"\n"})
	dir := t.TempDir()
	hook := filepath.Join(dir, "hooks", "pre-commit")
	writeFile(t, hook, `#!/bin/sh
for who in "$(git var GIT_AUTHOR_IDENT)" "$(git var GIT_COMMITTER_IDENT)" "<$(git config user.email)> "; do
  case "$who" in *"<bot@example.com> "*) ;; *) echo "허락하지 않은 커밋 메일" >&2; exit 1 ;; esac
done
`)
	if err := os.Chmod(hook, 0o755); err != nil {
		t.Fatal(err)
	}
	config := filepath.Join(dir, "gitconfig")
	writeFile(t, config, "[core]\n\thooksPath = "+filepath.Dir(hook)+"\n")
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	prepare := func(who Identity) (*Workspace, error) {
		return Prepare(context.Background(), runner.Host{}, remote, "main", t.TempDir(), "h", false, who)
	}
	if _, err := prepare(Identity{Email: "bot@example.com"}); err != nil {
		t.Errorf("허락한 계정: %v", err)
	}
	if _, err := PrepareScout(context.Background(), runner.Host{}, remote, "main", t.TempDir(), Identity{Email: "bot@example.com"}); err != nil {
		t.Errorf("점검의 작업 폴더: %v", err)
	}
	for _, who := range []Identity{{}, {Email: "blocked@example.com"}} {
		_, err := prepare(who)
		if err == nil || errors.Is(err, ErrConfig) || !strings.Contains(err.Error(), "허락하지 않은 커밋 메일") || strings.Contains(err.Error(), "blocked@example.com") {
			t.Errorf("%+v: %v", who, err)
		}
	}
}

func treeIdentity(t *testing.T, w *Workspace) string {
	t.Helper()
	got, err := gitx.Run(t.Context(), w.Tree, "log", "-1", "--format=%an <%ae> %cn <%ce>")
	if err != nil {
		t.Fatal(err)
	}
	return got
}

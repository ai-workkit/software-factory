package runner

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// runGuarded는 감싼 argv를 컨테이너 대신 이 컴퓨터의 sh로 dir에서 돌린다. path가 있으면 그것만 PATH로 준다.
func runGuarded(t *testing.T, dir, path string, argv []string) (string, int) {
	t.Helper()
	sh, err := exec.LookPath(argv[0])
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(sh, argv[1:]...)
	cmd.Dir = dir
	if path != "" {
		cmd.Env = []string{"PATH=" + path}
	}
	out, exit, err := run(cmd, "입력")
	if err != nil {
		t.Fatal(err)
	}
	return out, exit
}

// 호스트에서 만든 지문은 같은 폴더에서 돌린 find, sort, cksum의 것과 같고, 목록이 다르면 명령을 돌리지 않는다.
func TestGuarded_MatchesShellListing(t *testing.T) {
	const differs = "컨테이너에 보이는 작업 폴더가 호스트와 다릅니다"
	touch := func(t *testing.T, path string) {
		t.Helper()
		if err := errors.Join(os.MkdirAll(filepath.Dir(path), 0o755), os.WriteFile(path, nil, 0o644)); err != nil {
			t.Fatal(err)
		}
	}
	for name, fill := range map[string]func(t *testing.T, dir string){
		"빈 폴더": func(*testing.T, string) {},
		"하위 폴더": func(t *testing.T, dir string) {
			for _, f := range []string{"a/b/c", "a/b-1", "a.txt", "a-/x", "Z"} {
				touch(t, filepath.Join(dir, f))
			}
		},
		"숨은 파일": func(t *testing.T, dir string) { touch(t, filepath.Join(dir, ".git/objects/17/x")) },
		"공백과 한글과 줄바꿈 이름": func(t *testing.T, dir string) {
			for _, f := range []string{"a b", " 앞 공백", "한글/이름", "줄\n바꿈", "끝 줄바꿈\n", "\n앞", "*"} {
				touch(t, filepath.Join(dir, f))
			}
		},
		"링크": func(t *testing.T, dir string) {
			touch(t, filepath.Join(dir, "real/f"))
			for from, to := range map[string]string{"folder": "real", "broken": "없음", "out": "/"} {
				if err := os.Symlink(to, filepath.Join(dir, from)); err != nil {
					t.Fatal(err)
				}
			}
		},
		"읽을 수 없는 폴더": func(t *testing.T, dir string) {
			touch(t, filepath.Join(dir, "closed/f"))
			if err := os.Chmod(filepath.Join(dir, "closed"), 0); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = os.Chmod(filepath.Join(dir, "closed"), 0o755) })
		},
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			fill(t, dir)
			argv, err := guarded(dir, []string{"sh", "-c", `echo "돌았음 $1"; cat; exit 3`, "sh", "a  b"})
			if err != nil {
				t.Fatal(err)
			}
			if out, exit := runGuarded(t, dir, "", argv); exit != 3 || out != "돌았음 a  b\n입력" {
				t.Errorf("같은 목록: exit=%d out=%q", exit, out)
			}
			touch(t, filepath.Join(dir, "더한 파일"))
			if out, exit := runGuarded(t, dir, "", argv); exit != 125 || !strings.Contains(out, differs) || strings.Contains(out, "돌았음") {
				t.Errorf("다른 목록: exit=%d out=%q", exit, out)
			}
		})
	}

	// find, sort, cksum이 없는 이미지는 통과가 아니라 125다
	argv, err := guarded(t.TempDir(), []string{"/bin/echo", "돌았음"})
	if err != nil {
		t.Fatal(err)
	}
	if out, exit := runGuarded(t, t.TempDir(), t.TempDir(), argv); exit != 125 || strings.Contains(out, "돌았음") {
		t.Errorf("도구 없음: exit=%d out=%q", exit, out)
	}
}

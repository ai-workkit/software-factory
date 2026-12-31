package workspace

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// 검증, 재현 확인, 재준비는 부를 때마다 새 경로에서 돌고 직전 폴더와 그 HOME을 남기지 않는다.
func TestVerifyAndSetup_UseNewFolders(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	ran := filepath.Join(t.TempDir(), "ran")
	remote := remoteRepo(t, map[string]string{
		ConfigPath: "setup:\n  - pwd >> " + ran + "\nverify:\n  - pwd >> " + ran + "\nrefresh_setup_on: [deps.txt]\n",
		"deps.txt": "v1\n",
	})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "n", false, Identity{})
	if err != nil {
		t.Fatal(err)
	}
	// check는 마지막 명령이 돈 폴더의 이름과, 남은 준비·검증 폴더를 본다
	check := func(step, in string, left ...string) {
		t.Helper()
		lines := strings.Fields(readFile(t, ran))
		last := lines[len(lines)-1]
		if got := filepath.Base(last); got != in {
			t.Errorf("%s: 돈 폴더 = %s, 기대 %s", step, got, in)
		}
		var names []string
		entries, err := os.ReadDir(filepath.Dir(w.Tree))
		if err != nil {
			t.Fatal(err)
		}
		for _, e := range entries {
			if strings.HasPrefix(e.Name(), "setup") || strings.HasPrefix(e.Name(), "verify") {
				names = append(names, e.Name())
			}
		}
		if !slices.Equal(names, left) {
			t.Errorf("%s: 남은 폴더 = %q, 기대 %q", step, names, left)
		}
		// Docker 방식에서 생기는 컨테이너용 HOME을 흉내 낸다
		if err := os.MkdirAll(runner.HomeDir(last), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	verify := func(step string, call func() (bool, string, string, error), in string, left ...string) {
		t.Helper()
		if ok, failed, out, err := call(); err != nil || !ok {
			t.Fatalf("%s: ok=%v failed=%q out=%q err=%v", step, ok, failed, out, err)
		}
		check(step, in, left...)
	}
	setup := func() (bool, string, string, error) { return w.RunSetup(ctx) }
	full := func() (bool, string, string, error) { return w.RunVerify(ctx) }
	base := func() (bool, string, string, error) { return w.RunVerifyOnBase(ctx, []string{"deps.txt"}) }

	verify("준비", setup, "setup-1", "setup-1")
	writeFile(t, filepath.Join(w.Tree, "deps.txt"), "v2\n")
	_, files, _, err := w.Collect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	verify("검증", full, "verify-1", "setup-1", "setup-1.home", "verify-1", "verify-1.home")
	verify("재현 확인", base, "verify-2", "setup-1", "setup-1.home", "verify-2", "verify-2.home")
	verify("다시 검증", full, "verify-3", "setup-1", "setup-1.home", "verify-3", "verify-3.home")
	if r, err := w.RefreshSetup(ctx, files); err != nil || !r.OK {
		t.Fatalf("다시 준비: %+v %v", r, err)
	}
	check("다시 준비", "setup-2", "setup-2", "verify-3", "verify-3.home")
}

const differs = "컨테이너에 보이는 작업 폴더가 호스트와 다릅니다"

// frontDocker는 PATH 맨 앞에 docker 대역을 두고, 마운트가 어긋난 컨테이너를 흉내 낼 빈 폴더를 돌려준다.
// FAKE_EMPTY에 그 폴더를 넣으면 대역은 작업 폴더 대신 그것을 /work로 본다. HOME 마운트 등 나머지는 그대로다.
func frontDocker(t *testing.T, script string) (empty string) {
	t.Helper()
	bin := t.TempDir()
	if err := os.WriteFile(filepath.Join(bin, "docker"), []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("FAKE_EMPTY", "")
	return t.TempDir()
}

// 테스트 파일이 하나도 안 보여도 0으로 끝나는 검증이다. 컨테이너의 작업 폴더가 비어 보이면 통과가 아니라 오류여야 한다.
func containerRepo(t *testing.T) string {
	return remoteRepo(t, map[string]string{
		ConfigPath:  "verify:\n  - \"ls *_test 2>/dev/null; exit 0\"\n",
		"a_test":    "",
		"한글 이름.txt": "",
		".hidden/x": "",
		"줄\n바꿈":     "",
	})
}

// wantMismatch는 검증과 재현 확인이 통과도 검증 실패도 아닌 오류로 끝나는지 본다.
func wantMismatch(t *testing.T, w *Workspace) {
	t.Helper()
	ctx := context.Background()
	for name, call := range map[string]func() (bool, string, string, error){
		"검증":    func() (bool, string, string, error) { return w.RunVerify(ctx) },
		"재현 확인": func() (bool, string, string, error) { return w.RunVerifyOnBase(ctx, []string{"a_test"}) },
	} {
		if ok, failed, out, err := call(); ok || err == nil || !strings.Contains(err.Error(), differs) {
			t.Errorf("%s: ok=%v failed=%q out=%q err=%v", name, ok, failed, out, err)
		}
	}
}

func preparedContainer(t *testing.T, box runner.Docker) *Workspace {
	t.Helper()
	ctx := context.Background()
	w, err := Prepare(ctx, box, containerRepo(t), "main", t.TempDir(), "c", false, Identity{})
	if err != nil {
		t.Fatal(err)
	}
	if ok, _, _, err := w.RunSetup(ctx); err != nil || !ok {
		t.Fatalf("준비: ok=%v err=%v", ok, err)
	}
	if _, _, _, err := w.Collect(ctx); err != nil {
		t.Fatal(err)
	}
	if ok, failed, out, err := w.RunVerify(ctx); err != nil || !ok || !strings.Contains(out, "a_test") {
		t.Fatalf("정상 폴더의 검증: ok=%v failed=%q out=%q err=%v", ok, failed, out, err)
	}
	return w
}

// 컨테이너가 본 작업 폴더가 비어 있으면 검증이 통과로 나오지 않는다. docker 대역은 명령을 이 컴퓨터에서 돌린다.
func TestVerify_EmptyMountIsNotPass(t *testing.T) {
	isolateGit(t)
	empty := frontDocker(t, `#!/bin/sh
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
`)
	w := preparedContainer(t, runner.Docker{Image: "img"})
	t.Setenv("FAKE_EMPTY", empty)
	wantMismatch(t, w)
}

// 진짜 docker로 같은 것을 본다. 대역은 작업 폴더의 마운트만 바꾸고 진짜 docker를 부른다.
// FACTORY_DOCKER_IMAGE(sh, find, sort, cksum이 있는 이미지)를 줄 때만 돈다. CI에서는 빠지면 실패다.
// docker가 가상 머신에서 돌면 TMPDIR을 그 가상 머신과 함께 쓰는 폴더로 준다.
func TestVerify_RealDockerEmptyMount(t *testing.T) {
	image := os.Getenv("FACTORY_DOCKER_IMAGE")
	if image == "" {
		if os.Getenv("CI") != "" {
			t.Fatal("CI에는 FACTORY_DOCKER_IMAGE가 있어야 합니다")
		}
		t.Skip("FACTORY_DOCKER_IMAGE가 없어 진짜 docker로 보지 않음")
	}
	isolateGit(t)
	real, err := exec.LookPath("docker")
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("REAL_DOCKER", real)
	empty := frontDocker(t, `#!/bin/sh
n=$#
while [ $n -gt 0 ]; do
  a=$1
  shift
  case "$a" in *:/work) [ -n "$FAKE_EMPTY" ] && a=$FAKE_EMPTY:/work ;; esac
  set -- "$@" "$a"
  n=$((n - 1))
done
exec "$REAL_DOCKER" "$@"
`)
	ctx := context.Background()
	box := runner.Docker{Image: image}
	w := preparedContainer(t, box)

	argv := []string{"sh", "-c", `echo ran > ran; cat; exit 3`}
	if out, exit, err := box.Run(ctx, w.Tree, runner.PhaseVerify, argv, "입력"); err != nil || exit != 3 || out != "입력" {
		t.Errorf("정상 폴더: out=%q exit=%d err=%v", out, exit, err)
	}
	if got := readFile(t, filepath.Join(w.Tree, "ran")); got != "ran\n" {
		t.Errorf("명령이 작업 폴더에 쓴 것 = %q", got)
	}

	t.Setenv("FAKE_EMPTY", empty)
	wantMismatch(t, w)
	if out, exit, err := box.Run(ctx, w.Tree, runner.PhaseAgent, argv, "입력"); exit != 125 || err == nil || !strings.Contains(out, differs) {
		t.Errorf("빈 마운트: out=%q exit=%d err=%v", out, exit, err)
	}
	if entries, err := os.ReadDir(empty); err != nil || len(entries) != 0 {
		t.Errorf("명령이 돌았음: %v %v", entries, err)
	}
}

// 작업 사본의 첫 커밋이 뒤에서 gc를 띄우면 컨테이너를 띄우는 사이에 목록이 바뀌어 대조가 어긋난다.
func TestPrepare_NoGCInTree(t *testing.T) {
	isolateGit(t)
	config := filepath.Join(t.TempDir(), "gitconfig")
	writeFile(t, config, "[gc]\n\tauto = 1\n\tautoDetach = false\n[maintenance]\n\tautoDetach = false\n")
	files := map[string]string{ConfigPath: "verify:\n  - \"true\"\n"}
	for i := range 2000 { // objects/17에 둘 이상 생겨야 gc가 돈다
		files["f/"+strconv.Itoa(i)] = strconv.Itoa(i)
	}
	remote := remoteRepo(t, files)
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	w, err := Prepare(context.Background(), runner.Host{}, remote, "main", t.TempDir(), "g", false, Identity{})
	if err != nil {
		t.Fatal(err)
	}
	if packs, err := filepath.Glob(filepath.Join(w.Tree, ".git/objects/pack/*.pack")); err != nil || len(packs) != 0 {
		t.Errorf("사본에서 gc가 돌았음: %v %v", packs, err)
	}
}

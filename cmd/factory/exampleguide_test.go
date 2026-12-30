package main

import (
	"bytes"
	"context"
	"encoding/csv"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// examples/replay-guide의 두 설정은 에이전트에게 AGENTS.md를 읽히는지만 다르고,
// 둘 다 호출마다 비용 상한을 걸고 셸 도구 없이 권한 확인을 켠 채 돈다.
func TestExampleReplayGuide_Configs(t *testing.T) {
	load := func(name string) []string {
		cfg, _, err := loadConfig(filepath.Join("..", "..", "examples", "replay-guide", name))
		if err != nil {
			t.Fatal(err)
		}
		return cfg.Agent.Command
	}
	with, without := load("with.yaml"), load("without.yaml")
	value := func(cmd []string, flag string) string {
		if i := slices.Index(cmd, flag); i >= 0 && i+1 < len(cmd) {
			return cmd[i+1]
		}
		return ""
	}
	for name, cmd := range map[string][]string{"with": with, "without": without} {
		for flag, want := range map[string]string{
			"--max-budget-usd":  "0.20",
			"--permission-mode": "acceptEdits",
			"--tools":           "Read,Edit,Write,Glob,Grep",
			"--setting-sources": "project",
		} {
			if got := value(cmd, flag); got != want {
				t.Errorf("%s: %s = %q, 기대 %q", name, flag, got, want)
			}
		}
		if slices.ContainsFunc(cmd, func(a string) bool { return strings.Contains(a, "dangerously") }) {
			t.Errorf("%s: 권한 확인을 끄는 옵션이 있습니다", name)
		}
	}
	// without에서 덧붙인 것을 빼면 with와 같아야 한다.
	same := slices.Clone(without)
	if i := slices.Index(same, "--disallowedTools"); i >= 0 && value(same, "--disallowedTools") == "Read(AGENTS.md)" {
		same = slices.Delete(same, i, i+2)
	} else {
		t.Fatal("without: AGENTS.md를 여는 것을 막지 않습니다")
	}
	for i := range same {
		same[i] = strings.Replace(same[i], `,"**/AGENTS.md"`, "", 1)
	}
	if !slices.Equal(with, same) {
		t.Errorf("두 설정이 AGENTS.md 말고도 다릅니다\nwith    %q\nwithout %q", with, without)
	}
}

// 가짜 claude로 예시를 끝까지 돌린다. 규칙을 어긴 결과는 검증을 지나 올라가지만 holdout에서 떨어진다.
func TestExampleReplayGuide(t *testing.T) {
	gitIdentity(t)
	root, err := filepath.Abs(filepath.Join("..", ".."))
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", filepath.Join(root, "testdata", "factory", "replayguide")+string(os.PathListSeparator)+os.Getenv("PATH"))
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command("sh", filepath.Join(root, "examples", "replay-guide", "setup.sh"), dir).CombinedOutput(); err != nil {
		t.Fatalf("setup.sh: %v\n%s", err, out)
	}
	results := filepath.Join(dir, "results.csv")
	for _, label := range []string{"without", "with"} {
		var out bytes.Buffer
		if err := replayCmd(context.Background(), filepath.Join(dir, label+".yaml"), []string{"run", "-label", label, "-n", "1",
			"-cases", filepath.Join(dir, "cases"), "-out", results, "-work", filepath.Join(dir, "work")}, &out); err != nil {
			t.Fatalf("%s: %v\n%s", label, err, out.String())
		}
	}

	f, err := os.Open(results)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = f.Close() }()
	rows, err := csv.NewReader(f).ReadAll()
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]string{}
	for _, r := range rows[1:] {
		got[r[0]+"/"+r[1]] = r[4] + " " + r[6] // outcome holdout
	}
	for key, want := range map[string]string{
		"without/member-price": "published fail",
		"without/stock-count":  "published fail",
		"without/comment-line": "published pass",
		"with/member-price":    "published pass",
		"with/stock-count":     "published pass",
		"with/comment-line":    "published pass",
	} {
		if got[key] != want {
			t.Errorf("%s = %q, 기대 %q", key, got[key], want)
		}
	}
	// 떨어진 것은 기능 확인이 아니라 규칙 확인이어야 한다.
	for name, rule := range map[string]string{"member-price": "1790", "stock-count": `"$?" = 64`} {
		log, err := os.ReadFile(filepath.Join(dir, "work", "without", name, "1", "holdout.log"))
		if err != nil {
			t.Fatal(err)
		}
		last := ""
		for line := range strings.Lines(string(log)) {
			if strings.HasPrefix(line, "$ ") {
				last = line
			}
		}
		if !strings.Contains(last, rule) {
			t.Errorf("%s: 규칙 확인이 아닌 곳에서 떨어졌습니다\n%s", name, log)
		}
	}
	var out bytes.Buffer
	if err := replayCmd(context.Background(), "", []string{"compare", "-a", "without", "-b", "with", results}, &out); err != nil {
		t.Fatalf("compare: %v\n%s", err, out.String())
	}
	for _, want := range []string{"합계\t1/3\t3/3", "거짓 성공(올라갔지만 holdout 실패)\t2\t0"} {
		if !strings.Contains(out.String(), want) {
			t.Errorf("출력에 %q가 없습니다\n%s", want, out.String())
		}
	}
}

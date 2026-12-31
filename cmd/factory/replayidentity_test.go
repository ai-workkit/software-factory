package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/pipeline"
)

func identityOf(t *testing.T, path string, control bool) string {
	t.Helper()
	sha, err := replayIdentityOf(path, control, time.Now())
	if err != nil {
		t.Fatal(err)
	}
	return sha
}

func writeFile(t *testing.T, path, body string) string {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	return path
}

// 설정 파일이 같고 지시 틀만 다른 두 재생(대조와 지금)은 정체가 달라야 한다.
func TestReplayIdentity_ChangesWithInstruction(t *testing.T) {
	cfg := writeFile(t, filepath.Join(t.TempDir(), "f.yaml"), "agent: {command: [claude, -p]}\n")
	if identityOf(t, cfg, false) == identityOf(t, cfg, true) {
		t.Error("구현 지시가 달라도 정체가 같습니다")
	}
	a := replayIdentity{V: 1, Instructions: []pipeline.Instruction{{Name: "implement", Text: "a"}}}
	b := replayIdentity{V: 1, Instructions: []pipeline.Instruction{{Name: "implement", Text: "a."}}}
	sa, errA := a.sum()
	sb, errB := b.sum()
	if errA != nil || errB != nil || sa == sb {
		t.Errorf("지시 글 한 자 차이: %s %s %v %v", sa, sb, errA, errB)
	}
}

// 관찰 기한이 지나면 설정 파일은 그대로여도 두 번째 리뷰어가 받는 지시와 보안 지적의 처리가 달라진다.
func TestReplayIdentity_ChangesWhenObservationEnds(t *testing.T) {
	const reviewers = "agent: {command: [a]}\nreviewer: {command: [r]}\n"
	day := func(d int) time.Time { return time.Date(2027, 1, d, 0, 0, 0, 0, time.Local) }
	for _, c := range []struct {
		name, config string
		same         bool
	}{
		{"관찰 기한이 있음", reviewers + "second_reviewer: {command: [s], observe_until: \"2027-01-05\"}\n", false},
		{"관찰 기한이 없음", reviewers + "second_reviewer: {command: [s]}\n", true},
	} {
		cfg := writeFile(t, filepath.Join(t.TempDir(), "f.yaml"), c.config)
		var got []string
		for _, now := range []time.Time{day(4), day(5).Add(-time.Second), day(5), day(6)} {
			sha, err := replayIdentityOf(cfg, false, now)
			if err != nil {
				t.Fatal(err)
			}
			got = append(got, sha)
		}
		if got[0] != got[1] || got[2] != got[3] || (got[1] == got[2]) != c.same {
			t.Errorf("%s: %v", c.name, got)
		}
	}
}

// 명령도 지금 시각으로 정체를 센다. 지난 날을 적은 설정의 줄은 기한이 지난 정체로 남는다.
func TestReplayRun_UsesTodayForObservation(t *testing.T) {
	// 파일을 바꾸지 않아 리뷰까지 가지 않는다
	f := newReplayFixture(t, "true", "reviewer: {command: [\"true\"]}\nsecond_reviewer: {command: [\"true\"], observe_until: \"2020-01-01\"}\n")
	f.addCase("a", "", replayBody)
	if out, err := f.run("-n", "1"); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	before, err := replayIdentityOf(f.cfg, false, time.Date(2019, 1, 1, 0, 0, 0, 0, time.Local))
	if err != nil {
		t.Fatal(err)
	}
	if got := f.results(); strings.Contains(got, before) || !strings.Contains(got, identityOf(t, f.cfg, false)) {
		t.Errorf("관찰 중의 정체 %s\n%s", before, got)
	}
}

func TestReplayIdentity_IgnoresUnrelatedConfig(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "a", "mem", "n.md"), "규범")
	writeFile(t, filepath.Join(dir, "b", "other", "n.md"), "규범")
	a := writeFile(t, filepath.Join(dir, "a", "f.yaml"), "agent: {command: [claude, -p]}\nlimits: {max_attempts: 3}\nmemory: {dir: mem}\n")
	b := writeFile(t, filepath.Join(dir, "b", "f.yaml"), `# 주석
memory:
  dir: other
limits:
  min_free_mb: 1
  max_runs_per_day: 2
  max_in_review: 3
  review_reminder_days: 4
  max_tasks_per_poll: 5
  max_ci_reworks: 6
  revert_watch_days: 7
  scout_merged_days: 8
  max_attempts: 3
agent:
  command:
    - "claude"
    - '-p'
repo: {url: x, base: main}
tracker: {kind: localmd}
publisher: {kind: local}
notifier: {kind: log}
heartbeat: {url_env: X}
work_dir: /tmp/x
record: {prompt_max_bytes: 9}
`)
	if identityOf(t, a, false) != identityOf(t, b, false) {
		t.Error("재생에 닿지 않는 차이로 정체가 바뀌었습니다")
	}
	only := writeFile(t, filepath.Join(dir, "a", "only.yaml"), "agent: {command: [claude, -p]}\nlimits: {min_free_mb: 1}\n")
	none := writeFile(t, filepath.Join(dir, "a", "none.yaml"), "agent: {command: [claude, -p]}\n")
	if identityOf(t, only, false) != identityOf(t, none, false) {
		t.Error("뺀 키만 있던 limits가 남아 정체가 바뀌었습니다")
	}
	// 닿는 것은 바꾼다: 설정 값, 문맥 페이지의 내용. 대조 지시는 문맥을 보지 않는다.
	before, control := identityOf(t, a, false), identityOf(t, a, true)
	writeFile(t, filepath.Join(dir, "a", "mem", "n.md"), "바뀐 규범")
	if identityOf(t, a, false) == before {
		t.Error("문맥이 바뀌어도 정체가 같습니다")
	}
	if identityOf(t, a, true) != control {
		t.Error("대조 지시의 정체가 문맥에 따라 바뀌었습니다")
	}
	more := writeFile(t, filepath.Join(dir, "a", "more.yaml"), "agent: {command: [claude, -p]}\nlimits: {max_attempts: 4}\n")
	if identityOf(t, more, false) == identityOf(t, none, false) {
		t.Error("시도 상한이 달라도 정체가 같습니다")
	}
}

func TestReplayIdentity_KnownVector(t *testing.T) {
	for _, body := range []string{
		"agent: {command: [claude, -p]}\nlimits: {max_attempts: 3}\n",
		"# 주석\nlimits:\n  max_attempts: 3\nagent:\n  command:\n  - claude\n  - \"-p\"\n",
	} {
		raw := map[string]any{}
		if err := replayReadYAML(writeFile(t, filepath.Join(t.TempDir(), "f.yaml"), body), &raw); err != nil {
			t.Fatal(err)
		}
		got, err := replayIdentity{V: 1, Config: raw, Memory: []replayPage{},
			Instructions: []pipeline.Instruction{{Name: "implement", Text: "지시 <a>"}}}.sum()
		if want := "62b7f4084e5849762d088eabb9024ad6c711328640700730bd9d6077be9aa539"; err != nil || got != want {
			t.Errorf("%s, %v, 기대 %s", got, err, want)
		}
	}
}

// 운영 설정으로는 대조 지시를 켤 수 없다.
func TestConfig_ControlArmIsNotAKey(t *testing.T) {
	for _, body := range []string{"control: true\n", "control_arm: true\n", "agent: {control: true}\n", "mode: {control: true}\n"} {
		_, _, err := loadConfig(writeFile(t, filepath.Join(t.TempDir(), "f.yaml"), body))
		if err == nil || !strings.Contains(err.Error(), "not found") {
			t.Errorf("%q: %v", body, err)
		}
	}
}

// 그림자 판정은 재생 결과에 닿지 않고, 명세 검사는 지시와 결과를 바꾼다.
func TestReplayIdentity_ShadowMergeAndSpecCheck(t *testing.T) {
	dir := t.TempDir()
	const base = "agent: {command: [claude, -p]}\n"
	plain := writeFile(t, filepath.Join(dir, "a.yaml"), base)
	shadow := writeFile(t, filepath.Join(dir, "b.yaml"), base+"shadow_merge: true\n")
	spec := writeFile(t, filepath.Join(dir, "c.yaml"), base+"spec_check: {command: [claude, -p]}\n")
	if identityOf(t, plain, false) != identityOf(t, shadow, false) {
		t.Error("shadow_merge로 정체가 바뀌었습니다")
	}
	if identityOf(t, plain, false) == identityOf(t, spec, false) {
		t.Error("명세 검사를 켜도 정체가 같습니다")
	}
	// 설정 키만으로도 정체는 달라지므로, 지시 틀이 정체에 드는지는 따로 본다
	cfg, _, err := loadConfig(spec)
	if err != nil {
		t.Fatal(err)
	}
	raw := map[string]any{}
	if err := replayReadYAML(spec, &raw); err != nil {
		t.Fatal(err)
	}
	without := replayIdentity{V: 1, Config: raw, Memory: []replayPage{}, Instructions: pipeline.Instructions(pipeline.InstructionOptions{AskQuestions: cfg.Agent.AskQuestions})}
	sha, err := without.sum()
	if err != nil || sha == identityOf(t, spec, false) {
		t.Errorf("명세 검사 지시가 정체에 없습니다: %v", err)
	}
}

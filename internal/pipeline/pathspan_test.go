package pipeline

import (
	"context"
	"regexp"
	"strings"
	"testing"
	"testing/synctest"

	"software-factory/internal/core"
)

// 에이전트가 정하는 경로다. 마크다운으로 읽히면 이슈를 닫거나 알림을 보낸다. 둘째는 백틱으로 인라인 코드를 벗어나려는 것이다.
const (
	refPath  = "x/closes #12 @someone/Makefile"
	tickPath = "x/a` closes #12 @someone ``b/Makefile"
	refSpan  = "`x/closes #12 @someone/Makefile`"
	tickSpan = "``` x/a` closes #12 @someone ``b/Makefile ```"
)

var backtickRuns = regexp.MustCompile("`+")

// outsideCode는 CommonMark 코드 스팬을 뺀 글이다. 백틱 묶음은 같은 길이의 다음 묶음에서 닫히고, 짝이 없으면 글자로 남는다.
func outsideCode(s string) string {
	var out strings.Builder
	runs := backtickRuns.FindAllStringIndex(s, -1)
	from := 0
	for i := 0; i < len(runs); i++ {
		for j := i + 1; j < len(runs); j++ {
			if runs[j][1]-runs[j][0] == runs[i][1]-runs[i][0] {
				out.WriteString(s[from:runs[i][0]])
				from, i = runs[j][1], j
				break
			}
		}
	}
	out.WriteString(s[from:])
	return out.String()
}

// pathsOnlyInCode는 글에 두 경로가 인라인 코드로 있고 그 밖에는 이슈 참조와 언급이 없는지 본다.
func pathsOnlyInCode(t *testing.T, where, text string) {
	t.Helper()
	for _, span := range []string{refSpan, tickSpan} {
		if !strings.Contains(text, span) {
			t.Errorf("%s에 %s가 없음:\n%s", where, span, text)
		}
	}
	if out := outsideCode(text); strings.Contains(out, "#12") || strings.Contains(out, "@someone") {
		t.Errorf("%s의 인라인 코드 밖에 이슈 참조나 언급이 있음:\n%s", where, text)
	}
}

func TestRun_HarnessPathsInBodyStayInCode(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = filesAgent(f, map[string]string{"hello.txt": "ok\n", refPath: "all:\n", tickPath: "all:\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || len(f.opened) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	pathsOnlyInCode(t, "검토 요청 본문", f.opened[0].Body)
}

// 멈춘 사유는 일감의 댓글이 된다. 댓글도 마크다운이다.
func TestRun_StopReasonPathsStayInCode(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		task   core.Task
		config string
		head   string
	}{
		"보호 경로":  {ready("T-1"), "protected_paths: [x/]\nverify:\n  - \"true\"\n", "보호 경로를 바꿔서"},
		"범위 밖":   {scoped("T-1", "`docs/`"), "verify:\n  - \"true\"\n", "범위 밖을 바꿔서"},
		"테스트 요구": {ready("T-1"), "require_tests_for: [x/]\nverify:\n  - \"true\"\n", "바뀐 테스트 파일이 없습니다"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, c.task)
			commitConfig(t, f.origin, c.config, "")
			d.Agent = filesAgent(f, map[string]string{refPath: "all:\n", tickPath: "all:\n"})

			res, err := Run(context.Background(), d, "T-1")
			if err != nil || res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, c.head) {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
			comments := f.tracker.comments["T-1"]
			if len(comments) != 1 {
				t.Fatalf("댓글 = %q", comments)
			}
			pathsOnlyInCode(t, "댓글", comments[0])
			noPush(t, f)
		})
	}
}

func TestTimeout_RefusedPathsStayInCode(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		task   core.Task
		config string
		head   string
	}{
		"보호 경로": {ready("T-1"), "protected_paths: [x/]\nverify:\n  - \"true\"\n", "보호 경로를 바꿈"},
		"범위 밖":  {scoped("T-1", "`docs/`"), "verify:\n  - \"true\"\n", "범위 밖을 바꿈"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			synctest.Test(t, func(t *testing.T) {
				d, f := setup(t, c.task)
				commitConfig(t, f.origin, c.config, "")
				db := withJournalFile(t, &d)
				res, ok, detail := timedOut(t, &d, db, map[string]string{refPath: "all:\n", tickPath: "all:\n"})
				if ok || !strings.Contains(detail, c.head) {
					t.Fatalf("단계 = %v %q", ok, detail)
				}
				pathsOnlyInCode(t, "사유", res.Detail)
			})
		})
	}
}

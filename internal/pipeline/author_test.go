package pipeline

import (
	"context"
	"os"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// 허용 목록(owner)에 없는 작성자의 일감은 어느 길로도 에이전트에 가지 않는다(#134).

const refused = `작성자 "outsider"가 허용 목록에 없습니다.`

// authorSetup은 허용 목록이 owner인 흐름과 author가 쓴 일감 하나다.
func authorSetup(t *testing.T, author string) (Deps, *fakes) {
	t.Helper()
	task := ready("T-1")
	task.Author = author
	d, f := setup(t, task)
	d.AllowedAuthors = []string{"owner"}
	d.Agent = writer(f, "ok\n", "ok 둘\n", "ok 셋\n")
	return d, f
}

// publishedThenAuthor는 허용된 작성자로 올린 뒤 작성자를 author로 바꾼 것이다.
func publishedThenAuthor(t *testing.T, author string) (Deps, *fakes) {
	t.Helper()
	d, f := authorSetup(t, "owner")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	f.tracker.tasks["T-1"].Author = author
	return d, f
}

func polls(t *testing.T, d Deps, n int) {
	t.Helper()
	for range n {
		if _, err := Poll(context.Background(), d, 0); err != nil {
			t.Fatal(err)
		}
	}
}

func refusals(f *fakes) (comments, notices int) {
	for _, c := range f.tracker.comments["T-1"] {
		if strings.Contains(c, refused) {
			comments++
		}
	}
	for _, n := range f.notified {
		if strings.Contains(n, refused) {
			notices++
		}
	}
	return comments, notices
}

func runCount(t *testing.T, d Deps) int {
	t.Helper()
	n, err := d.Journal.StartedSince(d.Now().AddDate(-1, 0, 0))
	if err != nil {
		t.Fatal(err)
	}
	return n
}

func TestRework_RefusesAuthorOutsideAllowList(t *testing.T) {
	t.Parallel()
	d, f := publishedThenAuthor(t, "outsider")
	before := git(t, f.origin, "rev-parse", "factory/T-1")
	for range 3 {
		f.feedback = []core.Feedback{{Author: "owner", Body: "고쳐 주세요"}}
		polls(t, d, 1)
	}
	if len(f.prompts) != 1 || runCount(t, d) != 1 {
		t.Errorf("에이전트 호출 %d회, 실행 %d개", len(f.prompts), runCount(t, d))
	}
	if after := git(t, f.origin, "rev-parse", "factory/T-1"); after != before {
		t.Error("브랜치가 움직임")
	}
	if c, n := refusals(f); c != 1 || n != 1 {
		t.Errorf("거절 코멘트 %d번, 알림 %d번: %v", c, n, f.notified)
	}
}

func TestCIRework_RefusesAuthorOutsideAllowList(t *testing.T) {
	t.Parallel()
	d, f := publishedThenAuthor(t, "outsider")
	d.MaxCIReworks = 2
	d.Publisher = &ciFakes{fakes: f, head: "h1", failed: []core.Feedback{{Author: "CI test", Body: "실패"}}}
	polls(t, d, 2)
	if len(f.prompts) != 1 || runCount(t, d) != 1 {
		t.Errorf("에이전트 호출 %d회, 실행 %d개", len(f.prompts), runCount(t, d))
	}
	if c, n := refusals(f); c != 1 || n != 1 {
		t.Errorf("거절 코멘트 %d번, 알림 %d번: %v", c, n, f.notified)
	}
}

// 사람이 review로 바꿨거나 남이 같은 이름의 브랜치를 올려 둔 일감은 팩토리가 올린 것이 아니다.
func TestRework_IgnoresTaskTheFactoryNeverPublished(t *testing.T) {
	t.Parallel()
	for _, outcome := range []string{"", core.OutcomeFailed, core.OutcomeInterrupted} {
		t.Run("outcome="+outcome, func(t *testing.T) {
			t.Parallel()
			d, f := authorSetup(t, "owner")
			f.tracker.tasks["T-1"].Status = core.StatusReview
			git(t, f.origin, "branch", "factory/T-1")
			if outcome != "" {
				run, err := d.Journal.Start("T-1", "제목", false, d.Now())
				if err != nil {
					t.Fatal(err)
				}
				if err := d.Journal.Finish(run, outcome, 1, "", "", d.Now()); err != nil {
					t.Fatal(err)
				}
			}
			runs := runCount(t, d)
			f.feedback = []core.Feedback{{Author: "owner", Body: "고쳐 주세요"}}
			polls(t, d, 2)
			if len(f.prompts) != 0 || runCount(t, d) != runs || len(f.asked) != 0 {
				t.Errorf("에이전트 호출 %d회, 실행 %d개, 수정 요청 조회 %d번", len(f.prompts), runCount(t, d), len(f.asked))
			}
		})
	}
}

// stopped는 올리기 전에 멈춰 닫히지 않은 실행이 있는 in_progress 일감이다.
func stopped(t *testing.T, author string) (Deps, *fakes) {
	t.Helper()
	d, f := authorSetup(t, author)
	if _, err := d.Journal.Start("T-1", "hello 추가", false, d.Now()); err != nil {
		t.Fatal(err)
	}
	f.tracker.tasks["T-1"].Status = core.StatusInProgress
	return d, f
}

func TestResume_RefusesAuthorBeforePush(t *testing.T) {
	t.Parallel()
	d, f := stopped(t, "outsider")
	for range 3 {
		results, err := Poll(context.Background(), d, 0)
		if err != nil || len(results) != 0 {
			t.Fatalf("결과 = %+v, 오류 = %v (접수하지 않은 일감은 세지 않음)", results, err)
		}
	}
	if len(f.prompts) != 0 || runCount(t, d) != 1 || len(f.opened) != 0 {
		t.Errorf("에이전트 호출 %d회, 실행 %d개, 검토 요청 %d개", len(f.prompts), runCount(t, d), len(f.opened))
	}
	assertClosedForAuthor(t, d)
	if c, n := refusals(f); c != 1 || n != 1 {
		t.Errorf("거절 코멘트 %d번, 알림 %d번: %v", c, n, f.notified)
	}
}

func assertClosedForAuthor(t *testing.T, d Deps) {
	t.Helper()
	open, err := d.Journal.Unfinished()
	if err != nil || len(open) != 0 {
		t.Fatalf("닫히지 않은 실행 = %v, 오류 = %v", open, err)
	}
	stats, err := d.Journal.Stats(d.Now().AddDate(-1, 0, 0))
	if err != nil || !slices.Contains(stats.Causes, journal.CauseStat{Cause: core.CauseAuthor, Runs: 1}) {
		t.Errorf("원인 = %+v, 오류 = %v", stats.Causes, err)
	}
}

func TestResume_RefusesAuthorAfterPush(t *testing.T) {
	t.Parallel()
	d, f := authorSetup(t, "owner")
	f.openErr = os.ErrDeadlineExceeded
	if _, err := Run(context.Background(), d, "T-1"); err == nil {
		t.Fatal("검토 요청 열기가 실패하지 않음")
	}
	f.tracker.tasks["T-1"].Author = "outsider"
	polls(t, d, 3)
	if len(f.prompts) != 1 || len(f.opened) != 0 || f.tracker.tasks["T-1"].Status != core.StatusInProgress {
		t.Errorf("에이전트 호출 %d회, 검토 요청 %d개, 상태 %s", len(f.prompts), len(f.opened), f.tracker.tasks["T-1"].Status)
	}
	assertClosedForAuthor(t, d)
	if c, n := refusals(f); c != 1 || n != 1 {
		t.Errorf("거절 코멘트 %d번, 알림 %d번: %v", c, n, f.notified)
	}
	if last := f.notified[len(f.notified)-1]; !strings.Contains(last, "factory/T-1") {
		t.Errorf("남은 브랜치를 알리지 않음: %q", last)
	}
}

func TestAllowedAuthor_ReworkCIReworkAndResumeStillRun(t *testing.T) {
	t.Parallel()
	t.Run("재작업", func(t *testing.T) {
		t.Parallel()
		d, f := publishedThenAuthor(t, "owner")
		f.feedback = []core.Feedback{{Author: "owner", Body: "고쳐 주세요"}}
		polls(t, d, 1)
		if got := git(t, f.origin, "show", "factory/T-1:hello.txt"); len(f.prompts) != 2 || got != "ok 둘" {
			t.Errorf("에이전트 호출 %d회, hello.txt = %q", len(f.prompts), got)
		}
	})
	t.Run("CI 재작업", func(t *testing.T) {
		t.Parallel()
		d, f := publishedThenAuthor(t, "owner")
		d.MaxCIReworks = 2
		d.Publisher = &ciFakes{fakes: f, head: "h1", failed: []core.Feedback{{Author: "CI test", Body: "실패"}}}
		polls(t, d, 1)
		if len(f.prompts) != 2 {
			t.Errorf("에이전트 호출 %d회", len(f.prompts))
		}
	})
	t.Run("올리기 전 이어 가기", func(t *testing.T) {
		t.Parallel()
		d, f := stopped(t, "owner")
		polls(t, d, 1)
		if len(f.prompts) != 1 || len(f.opened) != 1 {
			t.Errorf("에이전트 호출 %d회, 검토 요청 %d개", len(f.prompts), len(f.opened))
		}
	})
	t.Run("올린 뒤 이어 가기", func(t *testing.T) {
		t.Parallel()
		d, f := authorSetup(t, "owner")
		f.openErr = os.ErrDeadlineExceeded
		if _, err := Run(context.Background(), d, "T-1"); err == nil {
			t.Fatal("검토 요청 열기가 실패하지 않음")
		}
		polls(t, d, 1)
		if len(f.prompts) != 1 || len(f.opened) != 1 || f.tracker.tasks["T-1"].Status != core.StatusReview {
			t.Errorf("에이전트 호출 %d회, 검토 요청 %d개, 상태 %s", len(f.prompts), len(f.opened), f.tracker.tasks["T-1"].Status)
		}
	})
}

// markPublished는 팩토리가 그 일감을 올린 적이 있다고 저널에 적는다.
func markPublished(t *testing.T, d Deps, id string) {
	t.Helper()
	run, err := d.Journal.Start(id, "제목", false, d.Now())
	if err != nil {
		t.Fatal(err)
	}
	if err := d.Journal.Finish(run, core.OutcomePublished, 1, "cr://"+id, "", d.Now()); err != nil {
		t.Fatal(err)
	}
}

// 올리기 전에 멈춘 재작업 실행(일감은 review)은 다시 시작하지 않으므로 전처럼 interrupted로만 닫는다. 거절은 재작업이 한다.
func TestResume_ClosesStoppedReworkOfRefusedAuthorAsInterrupted(t *testing.T) {
	t.Parallel()
	d, f := publishedThenAuthor(t, "outsider")
	if _, err := d.Journal.Start("T-1", "hello 추가", false, d.Now()); err != nil {
		t.Fatal(err)
	}
	if _, err := Resume(context.Background(), d); err != nil {
		t.Fatal(err)
	}
	open, err := d.Journal.Unfinished()
	stats, serr := d.Journal.Stats(d.Now().AddDate(-1, 0, 0))
	if err != nil || serr != nil || len(open) != 0 || len(stats.Causes) != 0 || len(f.prompts) != 1 {
		t.Errorf("열린 실행 %v, 원인 %+v, 에이전트 호출 %d회", open, stats.Causes, len(f.prompts))
	}
	if c, n := refusals(f); c != 0 || n != 0 {
		t.Errorf("이어 가기가 거절을 알림: 코멘트 %d번, 알림 %d번", c, n)
	}
}

package pipeline

import (
	"context"
	"slices"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// 사례 파일(testdata/factory/judge/verdict.json)의 기대값은 다시 쓸 수 있어 리뷰와 명세 검사 단계에서 따로 본다.

const (
	approval = `{"verdict":"approve","issues":[]}`
	// 바깥 객체의 문법이 깨진 채 안쪽 승인 객체 바로 뒤에서 잘린 반려
	cutRejection = "{\n# 사유\n\"verdict\":\"request_changes\",\"issues\":[\"a\"],\"sample\":" + approval
)

func markedAnswer(object string) string {
	return "살펴봤습니다.\n" + verdictBegin + "\n" + object + "\n" + verdictEnd + "\n"
}

func TestRun_CutReviewIsNeverAPass(t *testing.T) {
	t.Parallel()
	for name, answer := range map[string]string{
		"글 답의 잘린 반려":        cutRejection,
		"글 답의 표시 없는 승인":     approval,
		"출력 상한에 닿은 JSON 답":  `{"result":"{\"verdict\":\"approve\",\"issues\":[]}","stop_reason":"max_tokens"}`,
		"표시가 있어도 종료 사유가 잘림": `{"result":"FACTORY_VERDICT_BEGIN\n{\"verdict\":\"approve\"}\nFACTORY_VERDICT_END","stop_reason":"max_tokens"}`,
	} {
		for _, second := range []bool{false, true} {
			d, f := setup(t, ready("T-1"))
			d.Agent = writer(f, "ok\n")
			said := core.AgentFunc(func(context.Context, string, string) (string, error) { return answer, nil })
			d.Reviewer = said
			if second {
				d.Reviewer, d.SecondReviewer = reviewerSays(approval), said
			}
			res, err := Run(context.Background(), d, "T-1")
			if err == nil || res.Outcome != core.OutcomeFailed {
				t.Errorf("%s(두 번째 %v): 결과 = %+v, 오류 = %v", name, second, res, err)
			}
			if got := causes(t, d); !slices.Equal(got, []journal.CauseStat{{Cause: core.CauseReviewUnreadable, Runs: 1}}) {
				t.Errorf("%s(두 번째 %v): 원인 = %+v", name, second, got)
			}
			noPush(t, f)
		}
	}
}

func TestRun_CutSpecCheckIsNeverAPass(t *testing.T) {
	t.Parallel()
	for name, answer := range map[string]string{
		"글 답의 표시 없는 통과":    `{"ready":true,"questions":[]}`,
		"출력 상한에 닿은 JSON 답": `{"result":"{\"ready\":true,\"questions\":[]}","stop_reason":"max_tokens"}`,
	} {
		d, f := setup(t, ready("T-1"))
		calls := 0
		d.SpecChecker = checker(&calls, answer)
		d.Agent = forbidden(t)
		res, err := Run(context.Background(), d, "T-1")
		if err == nil || res.Outcome != core.OutcomeFailed {
			t.Errorf("%s: 결과 = %+v, 오류 = %v", name, res, err)
		}
		noPush(t, f)
	}
}

func TestRun_MarkedTextAnswersAreRead(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok ok\n")
	calls, reviews := 0, 0
	d.SpecChecker = checker(&calls, markedAnswer(`{"ready":true,"questions":[]}`))
	answers := []string{markedAnswer(`{"verdict":"request_changes","issues":["ok를 두 번 적어야 함"]}`), markedAnswer(approval)}
	d.Reviewer = core.AgentFunc(func(context.Context, string, string) (string, error) {
		reviews++
		return answers[reviews-1], nil
	})
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

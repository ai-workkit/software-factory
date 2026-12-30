package pipeline

import (
	"regexp"
	"slices"
	"strings"
)

// GitHub은 각주를 부르는 자리와 이름에 따라 정의를 화면에 내기도 하고 숨기기도 한다. 그 판정은 흉내 내지 않고,
// 각주 정의로 읽힐 수 있는 줄이 있는 일감은 에이전트를 부르기 전에 멈춘다(SPEC §5).

// noteProblem은 그 사유다.
const noteProblem = "일감 본문이나 수정 요청에 각주 정의(`[^이름]:`)로 읽힐 수 있는 줄이 있습니다. 코드 블록 안의 줄도 해당합니다. " +
	"각주의 글은 본문에 풀어 적고, 예시로 필요한 줄은 앞에 `예:` 같은 글자를 붙여 `[^`가 줄 머리에 오지 않게 적어 주세요."

// noteMark는 원문의 각주 줄이 지운 글에 남지 않았거나 수정 요청에 있을 때 앞에 붙여 AllowedPathProblem이 멈추게 하는 글이다.
const noteMark = "[^각주]:\n\n"

// 줄 머리의 빈칸, 인용, 목록 기호를 뺀 뒤의 각주 정의. 코드 블록, HTML 블록, 주석 안인지는 가리지 않는다
var noteDefinition = regexp.MustCompile(`^(?:[\s\p{Z}>]|[-*+]|[0-9]{1,9}[.)])*\[\^[^\]]+\]:`)

// noteDefined는 글에 각주 정의로 읽힐 수 있는 줄이 있는지다. 숨은 글을 지우기 전의 원문을 넣는다.
// 코드 블록 안인지는 보지 않는다. 블록의 시작과 끝을 GitHub과 다르게 읽어도 예외가 잘못 적용되지 않는다.
// 보이지 않는 문자와 제어 문자(BOM, 폭 없는 빈칸, 폼 피드, 세로 탭)는 줄 머리에서 빼고도 본다.
func noteDefined(raw string) bool {
	for line := range strings.SplitSeq(normalizeNewlines(raw), "\n") {
		if noteDefinition.MatchString(line) || noteDefinition.MatchString(stripInvisible(line)) {
			return true
		}
	}
	return false
}

// markNotes는 raws 가운데 각주 정의로 읽힐 수 있는 줄이 있으면 clean 앞에 noteMark를 붙인다.
func markNotes(clean string, raws ...string) string {
	if slices.ContainsFunc(raws, noteDefined) {
		return noteMark + clean
	}
	return clean
}

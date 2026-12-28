package pipeline

import (
	"regexp"
	"slices"
	"strings"
)

// GitHub은 각주를 부르는 자리와 이름에 따라 정의를 화면에 내기도 하고 숨기기도 한다. 그 판정은 흉내 내지 않고,
// 각주 정의로 읽힐 수 있는 줄이 있는 일감은 에이전트를 부르기 전에 멈춘다(SPEC §5).

// noteProblem은 그 사유다.
const noteProblem = "일감 본문이나 수정 요청에 각주 정의(`[^이름]:`)로 읽힐 수 있는 줄이 있습니다. 각주의 글을 본문에 풀어 적어 주세요."

// noteMark는 원문의 각주 줄이 지운 글에 남지 않았거나 수정 요청에 있을 때 앞에 붙여 AllowedPathProblem이 멈추게 하는 글이다.
const noteMark = "[^각주]:\n\n"

var (
	// 줄 머리의 빈칸, 인용, 목록 기호를 뺀 뒤의 각주 정의. 들여 쓴 코드, HTML 블록, 주석 안인지는 가리지 않는다
	noteDefinition = regexp.MustCompile(`^(?:[\s\p{Z}>]|[-*+]|[0-9]{1,9}[.)])*\[\^[^\]]+\]:`)
	// htmlStart는 같은 머리를 뺀 뒤 `<`로 시작하는 줄이다
	htmlStart = regexp.MustCompile(`^(?:[\s\p{Z}>]|[-*+]|[0-9]{1,9}[.)])*<`)
)

// noteDefined는 글에 각주 정의로 읽힐 수 있는 줄이 있는지다. 숨은 글을 지우기 전의 원문을 넣는다.
// 울타리로 연 코드 블록 안의 줄만 뺀다. 울타리의 짝이 GitHub과 다를 수 있는 줄이 나오면 그 뒤는 울타리 안도 본다:
// 목록 항목 안에서 연 울타리, 코드 블록 밖에서 `<`로 시작하는 줄(HTML 블록의 시작과 끝을 GitHub과 다르게 읽을 수 있다),
// 보이지 않는 문자를 지워야 울타리가 되는 줄(GitHub은 글 머리의 BOM을 건너뛴다).
func noteDefined(raw string) bool {
	var b blockReader
	doubt := false
	for line := range strings.SplitSeq(normalizeNewlines(raw), "\n") {
		kind := b.next(line)
		fenced := kind == lineCode && b.fence != ""
		if fenced && !doubt {
			continue
		}
		bare := stripInvisible(line)
		if noteDefinition.MatchString(line) || noteDefinition.MatchString(bare) {
			return true
		}
		inList := kind == lineOpens && slices.ContainsFunc(b.nest, func(width int) bool { return width > quoteBlock })
		hidden := bare != line && fenceLine.MatchString(strings.TrimLeft(bare, " "))
		doubt = doubt || inList || hidden || !fenced && htmlStart.MatchString(bare)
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

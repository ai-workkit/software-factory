package pipeline

import (
	"encoding/json"
	"errors"
	"regexp"
	"strings"

	"software-factory/internal/agent"
)

// 종료 사유를 알 수 없는 답에서 판정의 시작과 끝을 가르는 표시 줄이다. 리뷰 지시와 명세 검사 지시가 적게 한다.
const (
	verdictBegin = "FACTORY_VERDICT_BEGIN"
	verdictEnd   = "FACTORY_VERDICT_END"
)

// verdictShape는 지시에 적는 판정의 모양이다.
func verdictShape(object string) string {
	return verdictBegin + "\n" + object + "\n" + verdictEnd + "\n"
}

// verdictText는 판정을 읽을 글이다. 잘린 답은 읽지 않는다. 글의 모양만으로는 잘린 답을 모두 가려낼 수 없어
// 끝까지 온 것을 종료 사유로 확인하지 못하면 표시 사이의 객체만 읽는다. Rust judge::answer의 verdict_text와 같다.
func verdictText(answer agent.Result) (string, error) {
	if answer.Ending == agent.EndingCut {
		return "", errors.New("답이 끝까지 오지 않아 판정을 읽지 않았습니다")
	}
	if object, ok := markedObject(answer.Text); ok {
		return object, nil
	}
	if answer.Ending == agent.EndingComplete {
		return answer.Text, nil
	}
	return "", errors.New("답에서 판정 표시(" + verdictBegin + ", " + verdictEnd + ")를 읽지 못했습니다")
}

// markedObject는 끝 표시 줄로 끝나는 답에서 마지막 시작 표시 줄과 끝 표시 줄 사이의 JSON 객체다.
// 끝 표시 뒤에는 공백과 코드 블록을 닫는 기호만 올 수 있다. 표시 사이에는 객체 하나와 그것을 감싼 코드 블록만 올 수 있다.
func markedObject(answer string) (string, bool) {
	lines := strings.Split(answer, "\n")
	end := len(lines) - 1
	for end >= 0 && strings.Trim(lines[end], " \t\r`~") == "" {
		end--
	}
	if end < 0 || strings.Trim(lines[end], " \t\r") != verdictEnd {
		return "", false
	}
	for begin := end - 1; begin >= 0; begin-- {
		if strings.Trim(lines[begin], " \t\r") != verdictBegin {
			continue
		}
		inner := strings.Trim(strings.Join(lines[begin+1:end], "\n"), " \t\r\n")
		if strings.HasPrefix(inner, "```") || strings.HasPrefix(inner, "~~~") {
			_, inner, _ = strings.Cut(inner, "\n")
		}
		inner = strings.Trim(inner, " \t\r\n`~")
		// 객체 앞에 다른 글이 있으면 lastObject가 그 안쪽의 객체만 돌려줄 수 있어 글 전체와 같아야 한다
		if inner == "" || lastObject(inner) != inner {
			return "", false
		}
		return inner, true
	}
	return "", false
}

// keyedBrace는 이름과 쌍점이 이어져 객체의 시작으로 보는 `{`다. 이름의 따옴표가 틀린 것도 객체로 본다.
// `{중괄호}`나 `if x {`처럼 설명 글에 든 중괄호는 맞지 않는다.
var keyedBrace = regexp.MustCompile(`^\{[ \t\r\n]*(?:"(?:[^"\\]|\\[^\n])*"|["']?[A-Za-z_][A-Za-z0-9_]*["']?)[ \t\r\n]*:`)

// lastObject는 답을 끝맺는 가장 바깥의 JSON 객체다. 없으면 빈 글이다.
// 앞에서부터 읽으며 객체를 통째로 넘겨서 안쪽 객체와 문자열 속의 `{`를 시작으로 세지 않는다.
// 마지막 객체가 잘렸거나 해석되지 않거나 뒤에 다른 글이 있으면 앞이나 안쪽의 객체를 대신 쓰지 않는다.
// 뒤에는 공백과 코드 블록을 닫는 기호만 올 수 있다. Rust judge::answer의 last_object와 같다.
func lastObject(answer string) string {
	last, rest := "", answer
	for {
		start := strings.IndexByte(rest, '{')
		if start < 0 {
			break
		}
		rest = rest[start:]
		var object json.RawMessage
		if json.NewDecoder(strings.NewReader(rest)).Decode(&object) == nil {
			last, rest = string(object), rest[len(object):]
			continue
		}
		if !keyedBrace.MatchString(rest) {
			// `{` 바로 뒤에서 잘린 객체일 수 있어 앞에서 읽은 것을 버린다
			last, rest = "", rest[1:]
			continue
		}
		end := closingBrace(rest)
		if end < 0 {
			return "" // 잘린 객체다. 뒤에 읽히는 객체가 있어도 그 안쪽이다
		}
		last, rest = "", rest[end:]
	}
	if strings.Trim(rest, " \t\r\n`~") != "" {
		return ""
	}
	return last
}

// closingBrace는 text 맨 앞의 `{`를 닫는 `}`의 바로 뒤 자리다. 큰따옴표 안의 중괄호는 세지 않는다. 닫히지 않으면 -1이다.
func closingBrace(text string) int {
	depth, quoted, escaped := 0, false, false
	for i := range len(text) {
		c := text[i]
		switch {
		case escaped:
			escaped = false
		case quoted && c == '\\':
			escaped = true
		case c == '"':
			quoted = !quoted
		case quoted:
		case c == '{':
			depth++
		case c == '}':
			if depth--; depth == 0 {
				return i + 1
			}
		}
	}
	return -1
}

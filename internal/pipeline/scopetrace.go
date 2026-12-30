package pipeline

import (
	"regexp"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"
)

// unreadScopeItem은 허용 경로를 적은 흔적이 있는데 읽은 패턴이 없다는 항목이다. 이 항목이 있는 일감은 AllowedPathProblem이 멈춘다.
const (
	unreadScopeItem    = "고쳐도 되는 경로: (읽지 못함)"
	unreadScopeSection = "## 범위\n\n- " + unreadScopeItem + "\n\n"
)

// unreadScopeProblem은 그 사유와 올바른 형식이다.
const unreadScopeProblem = "허용 경로를 적은 것으로 보이는데 읽은 패턴이 없습니다. 제목에 `범위`나 `scope`가 든 절에 ``- 고쳐도 되는 경로: `docs/`, `README.md` `` 모양의 목록 항목으로, 경로를 백틱으로 감싸 적어 주세요. 경로를 제한하지 않으려면 그 줄을 지워 주세요."

// scopeLabels는 허용 경로의 이름으로 보는 말이다. 빈칸을 빼고 소문자로 견준다.
var scopeLabels = []string{
	"고쳐도되는경로", "고쳐도되는파일", "고칠수있는경로", "수정가능한경로", "수정가능경로", "수정가능한파일", "수정할수있는경로", "수정해도되는경로",
	"변경가능한경로", "변경가능경로", "변경해도되는경로", "허용경로", "허용된경로", "allowedpaths", "allowedpath", "allowedfiles", "editablepaths",
}

var (
	// labelLead는 이름 앞에 올 수 있는 표시다. 주석 머리, Jira 매크로, HTML 태그, 체크박스, 번호, 마크다운과 괄호 기호.
	labelLead = regexp.MustCompile("^(?:<!|\\{[^{}]*\\}|<[^<>]*>|\\[x?\\]|[0-9]+[.)]|[>#*+_~|\\\\\"'`「」『』【】\\[\\]()（）•·▶■□●○※-])+")
	labelNote = regexp.MustCompile(`^[(（][^()（）]*[)）]`)
	// pathLike는 이름 뒤의 글에 경로를 적은 것으로 보이는 글자다.
	pathLike = regexp.MustCompile("[/*`]|\\.[a-z]")
	// itemMarker는 목록 항목의 머리다.
	itemMarker = regexp.MustCompile(`^[ \t]*(?:[-*+]|[0-9]+[.)])[ \t]+`)
	// templateLead는 양식 항목의 이름 앞에 올 수 있는 체크박스와 굵게, 기울임, 취소선 표시다. 빈칸을 뺀 꼴에서 본다.
	templateLead = regexp.MustCompile(`^(?:\[x?\])?[*_~]*`)
)

// templateNames는 일감 양식에서 허용 경로 항목 뒤에 오는 항목의 이름이다. 빈칸을 뺀 꼴이다.
var templateNames = []string{"범위밖", "보호경로"}

// labelClosers는 이름 바로 뒤에서 닫는 기호다.
const labelClosers = "*_~`\"'」』】]"

// scopeWritten은 코드 블록 밖의 줄에 허용 경로를 적은 흔적이 있는지다. 절과 목록 모양은 보지 않고 각주도 본다.
// 숨은 글을 지우기 전의 원문을 넣는다. github은 블록을 읽는 방식이다(blockReader.github).
func scopeWritten(raw string, github bool) bool {
	b := blockReader{github: github}
	for line := range strings.SplitSeq(normalizeNewlines(raw), "\n") {
		if b.next(line) == lineProse && namesScope(line) {
			return true
		}
	}
	return false
}

// namesScope는 줄이 허용 경로를 적는 꼴인지다. 이름이 줄 머리(표시는 뺌)에 있으면 뒤가 비었거나, 쌍점이나 표의 칸이 오거나,
// 경로처럼 보이는 글이 와야 한다. 줄 가운데의 이름은 따옴표와 백틱이 앞에 없고 뒤가 쌍점이거나 「는 …경로」일 때만 본다.
// 이름을 말하기만 하는 문장(「…경로를 읽는다」)은 세지 않는다.
func namesScope(line string) bool {
	s := compact(line)
	head := labelLead.ReplaceAllString(s, "")
	return slices.ContainsFunc(scopeLabels, func(label string) bool {
		if rest, ok := strings.CutPrefix(head, label); ok && writesPaths(rest, true) {
			return true
		}
		before, rest, ok := strings.Cut(s, label)
		return ok && !strings.ContainsAny(before, "`\"'「『") && writesPaths(rest, false)
	})
}

// compact는 이름을 견줄 때의 꼴이다. 폭 없는 문자와 빈칸을 빼고 소문자로 바꾼다.
func compact(line string) string {
	return strings.ToLower(strings.Join(strings.FieldsFunc(stripInvisible(line), unicode.IsSpace), ""))
}

// writesPaths는 이름 뒤의 글 rest가 경로를 적는 꼴인지다. head는 이름이 줄 머리에 있었는지다.
func writesPaths(rest string, head bool) bool {
	rest = strings.TrimLeft(rest, labelClosers)
	rest = strings.TrimLeft(labelNote.ReplaceAllString(rest, ""), labelClosers)
	rest = strings.TrimPrefix(rest, "들") // 복수형
	first, size := utf8.DecodeRuneInString(rest)
	switch {
	case size == 0:
		return head
	case strings.ContainsRune(":：", first):
		return true
	case strings.ContainsRune("은는", first):
		tail := rest[size:]
		listed := head && (strings.HasSuffix(tail, ":") || strings.HasSuffix(tail, "：") || strings.Contains(tail, "다음") || strings.Contains(tail, "아래"))
		return pathLike.MatchString(tail) || listed
	case !head:
		return false
	}
	return strings.ContainsRune("=|", first) || !unicode.Is(unicode.Hangul, first) && pathLike.MatchString(rest)
}

// listsScope는 범위 절에 「고쳐도 되는 경로」나 allowed paths로 시작하는 목록 항목이 있는지다. 이름 앞의 표시와 빈칸은 빼고 보고,
// 이름 뒤의 모양은 보지 않는다.
func listsScope(body string, github bool) bool {
	for item := range sectionItems(proseLinesAs(body, github)) {
		head := labelLead.ReplaceAllString(compact(item), "")
		if strings.HasPrefix(head, "고쳐도되는경로") || strings.HasPrefix(head, "allowedpaths") {
			return true
		}
	}
	return false
}

// dropNameOnly는 채우지 않은 양식의 항목을 빈 줄로 바꾼다. 적지 않은 것으로 보는 이름만의 목록 항목이다(unfilled).
func dropNameOnly(body string, github bool) string {
	text := normalizeNewlines(body)
	lines := readLinesWith(text, blockReader{github: github})
	comments := markdownComments(text, lines)
	out := strings.Split(text, "\n")
	for i, l := range lines {
		item := text[l.start:l.end]
		if nameOnly(item) && unfilled(text, lines[i+1:], item, commentAround(text, comments, l.end)) {
			out[i] = ""
		}
	}
	return strings.Join(out, "\n")
}

// commentAround는 at이 건너뛰는 주석(skippedComment) 안이면 그 주석의 끝이다. 아니면 0이다.
func commentAround(text string, comments []comment, at int) int {
	for _, c := range comments {
		if c.start <= at && at < c.end {
			if end, ok := skippedComment(text, strings.LastIndexByte(text[:c.start], '\n')+1); ok && at < end {
				return end
			}
		}
	}
	return 0
}

// skippedComment는 at에서 시작하는 줄이 건너뛰는 주석을 여는지와 그 주석의 끝이다. 빈칸 세 개 이하 뒤에서 `<!--`로 열고,
// 처음 나오는 `-->` 뒤에 그 줄의 빈칸만 있어야 한다. 숨은 글을 지우기 전의 원문을 본다.
// HTML은 `--!>`에서도 주석을 닫으므로 그것이 든 주석은 건너뛰지 않는다.
func skippedComment(text string, at int) (end int, ok bool) {
	open := at + len(text[at:]) - len(strings.TrimLeft(text[at:], " "))
	if open-at > 3 || !strings.HasPrefix(text[open:], commentOpen) {
		return 0, false
	}
	// `<!-->`는 여는 기호의 `--`에서 닫힌다
	from := open + len("<!")
	i := strings.Index(text[from:], commentClose)
	if i < 0 {
		return 0, false
	}
	end = from + i + len(commentClose)
	tail, _, _ := strings.Cut(text[end:], "\n")
	return end, strings.Trim(tail, " \t\r") == "" && !strings.Contains(text[open:end], "--!>")
}

// unfilled는 이름만의 항목 item 뒤에 값이 없는지다. 뒷줄 rest에서 빈 줄과 건너뛰는 주석을 지난 첫 글이 없거나, 제목이거나,
// 양식의 다음 항목이어야 한다. 제목과 항목은 item보다 깊지 않아야 한다. 그 밖의 글은 경로처럼 보이지 않아도 적은 것이다.
// 제목과 항목은 보이지 않는 문자를 빼지 않은 원문 줄에서 본다. 그 문자가 앞에 붙은 줄은 GitHub 화면에서 글로 나온다.
// around는 item이 든 주석의 끝이다. 그 주석의 뒷줄은 item에게 글이고 닫는 기호만 뺀다.
func unfilled(text string, rest []textLine, item string, around int) bool {
	skip := 0 // 건너뛰는 주석의 끝
	for _, l := range rest {
		line := text[l.start:l.end]
		switch {
		case l.start < skip:
			continue
		case l.start < around:
			if l.end >= around-len(commentClose) {
				line = text[l.start:max(l.start, around-len(commentClose))]
			}
		default:
			if end, ok := skippedComment(text, l.start); ok {
				skip = end
				continue
			}
		}
		if strings.TrimSpace(stripInvisible(line)) == "" {
			continue
		}
		return indent(line) <= indent(item) && (isHeading(strings.TrimLeft(line, " \t")) || templateItem(line))
	}
	return true
}

// isHeading은 뒤의 공백을 뗀 줄이 제목인지다. 절 제목을 읽는 곳처럼 `##` 뒤에 빈칸만 있는 줄은 제목이 아니다.
func isHeading(line string) bool {
	return headingLine.MatchString(strings.TrimRightFunc(line, unicode.IsSpace))
}

// templateItem은 줄이 양식의 `범위 밖`이나 `보호 경로` 항목인지다. 이름 뒤에는 아무것도 없거나 쌍점이 와야 한다.
func templateItem(line string) bool {
	marker := itemMarker.FindString(line)
	if marker == "" {
		return false
	}
	head := templateLead.ReplaceAllString(compact(line[len(marker):]), "")
	return slices.ContainsFunc(templateNames, func(name string) bool {
		rest, ok := strings.CutPrefix(head, name)
		rest = strings.TrimLeft(rest, "*_~")
		return ok && (rest == "" || strings.HasPrefix(rest, ":") || strings.HasPrefix(rest, "："))
	})
}

// nameOnly는 줄이 허용 경로의 이름만 적은 목록 항목인지다. 이름 뒤에는 닫는 기호, 복수형 `들`, 쌍점만 올 수 있다.
func nameOnly(line string) bool {
	if !itemMarker.MatchString(line) {
		return false
	}
	head := labelLead.ReplaceAllString(compact(line), "")
	return slices.ContainsFunc(scopeLabels, func(label string) bool {
		rest, ok := strings.CutPrefix(head, label)
		rest = strings.TrimPrefix(strings.TrimLeft(rest, labelClosers), "들")
		rest = strings.TrimLeft(rest, labelClosers+":：")
		return ok && rest == ""
	})
}

func indent(line string) int {
	return len(line) - len(strings.TrimLeft(line, " \t"))
}

// keepUnread는 raw에 허용 경로를 적은 흔적(범위 절의 항목 포함)이 있는데 clean에서 읽은 패턴도 문제도 없으면 unreadScopeSection을 앞에 붙인다.
// 그대로 두면 적지 않은 일감과 같아 범위를 검사하지 않고 돈다. 흔적은 블록을 읽는 어느 방식에서 보여도 있는 것으로 본다.
func keepUnread(raw, clean string) string {
	paths, problem := readAllowedPaths(clean)
	written := false
	for _, github := range blockWays {
		filled := dropNameOnly(raw, github)
		written = written || scopeWritten(filled, github) || listsScope(filled, github) || listsScope(dropNameOnly(clean, github), github)
	}
	if len(paths) > 0 || problem != "" || !written {
		return clean
	}
	return unreadScopeSection + clean
}

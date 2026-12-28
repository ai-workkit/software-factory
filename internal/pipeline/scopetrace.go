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
// 숨은 글을 지우기 전의 원문을 넣는다.
func scopeWritten(raw string) bool {
	var b blockReader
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
func listsScope(body string) bool {
	for item := range sectionItems(proseLines(body)) {
		head := labelLead.ReplaceAllString(compact(item), "")
		if strings.HasPrefix(head, "고쳐도되는경로") || strings.HasPrefix(head, "allowedpaths") {
			return true
		}
	}
	return false
}

// dropNameOnly는 채우지 않은 양식의 항목을 빈 줄로 바꾼다. 적지 않은 것으로 보는 이름만의 목록 항목이다(unfilled).
func dropNameOnly(body string) string {
	text := normalizeNewlines(body)
	lines := readLines(text)
	var closed []span
	for _, c := range markdownComments(text, lines) {
		// 닫히지 않은 주석은 뒤의 글을 가리지 않는다
		if strings.HasSuffix(text[c.start:c.end], commentClose) {
			closed = append(closed, c.span)
		}
	}
	out := strings.Split(text, "\n")
	bare := make([]string, len(lines))
	for n, l := range lines {
		bare[n] = lineWithout(text, l.span, closed)
	}
	for i, l := range lines {
		item := text[l.start:l.end]
		if !nameOnly(item) {
			continue
		}
		next := func(n int) string { return bare[n] }
		// 주석 안의 항목에게 같은 주석의 뒷줄은 글이다. 닫는 기호만 뺀다
		if at := slices.IndexFunc(closed, func(c span) bool { return c.start <= l.end && l.end < c.end }); at >= 0 {
			end := closed[at].end
			next = func(n int) string {
				if lines[n].start >= end {
					return bare[n]
				}
				return lineWithout(text, lines[n].span, []span{{end - len(commentClose), end}})
			}
		}
		if unfilled(item, i+1, len(lines), next) {
			out[i] = ""
		}
	}
	return strings.Join(out, "\n")
}

// lineWithout은 줄에서 구간들과 보이지 않는 문자를 뺀 것이다.
func lineWithout(text string, line span, spans []span) string {
	var here []span
	for _, s := range spans {
		if from, to := max(s.start, line.start), min(s.end, line.end); from < to {
			here = append(here, span{from - line.start, to - line.start})
		}
	}
	return stripInvisible(cut(text[line.start:line.end], here))
}

// unfilled는 이름만의 항목 item 뒤에 값이 없는지다. from번째 줄부터 빈 줄을 건너뛴 첫 글이 없거나, 제목이거나,
// 양식의 다음 항목이어야 한다. 제목과 항목은 item보다 깊지 않아야 한다. 그 밖의 글은 경로처럼 보이지 않아도 적은 것이다.
func unfilled(item string, from, to int, line func(int) string) bool {
	for n := from; n < to; n++ {
		text := line(n)
		if strings.TrimSpace(text) == "" {
			continue
		}
		return indent(text) <= indent(item) && (headingLine.MatchString(strings.TrimLeft(text, " \t")) || templateItem(text))
	}
	return true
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
// 그대로 두면 적지 않은 일감과 같아 범위를 검사하지 않고 돈다.
func keepUnread(raw, clean string) string {
	paths, problem := readAllowedPaths(clean)
	filled := dropNameOnly(raw)
	written := scopeWritten(filled) || listsScope(filled) || listsScope(dropNameOnly(clean))
	if len(paths) > 0 || problem != "" || !written {
		return clean
	}
	return unreadScopeSection + clean
}

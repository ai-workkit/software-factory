package pipeline

import (
	"regexp"
	"slices"
	"strings"
	"unicode"
)

// GitHub 화면에 나오지 않지만 주석, 보이지 않는 문자, 링크 정의가 아닌 것을 찾는다(SPEC §5).
// 링크 제목, 빈칸이 든 링크·그림의 주소, 빈칸이 든 그림의 대체 글, HTML 태그의 속성, `<? ?>` 같은 주석 밖의 HTML,
// 코드 블록 머리의 언어 이름 뒤 글, 부르지 않는 각주와 이름이 같은 둘째 각주다.

// markup은 Markdown의 문단과 HTML 블록을 읽어 찾은 것이다.
type markup struct {
	hidden []span     // 화면에 나오지 않아 지울 구간
	html   []span     // 문장 안의 태그와 `<? ?>`. 안에 적은 `<!--`가 화면에서 주석을 열 수 있다
	calls  []noteCall // 화면에 나오는 각주 부르기
}

type noteCall struct {
	label string
	at    int
}

// shownAttributes는 태그에 남기는 속성이다. 값에 빈칸이 있으면 이것도 지운다.
var shownAttributes = []string{"align", "colspan", "height", "href", "open", "rowspan", "src", "start", "valign", "width"}

var (
	openTag      = regexp.MustCompile(`^<[A-Za-z][A-Za-z0-9-]*(?:[ \t\n]+[A-Za-z_:][A-Za-z0-9_.:-]*(?:[ \t\n]*=[ \t\n]*(?:[^ \t\n"'=<>` + "`" + `]+|'[^']*'|"[^"]*"))?)*[ \t\n]*/?>`)
	closeTag     = regexp.MustCompile(`^</[A-Za-z][A-Za-z0-9-]*[ \t\n]*>`)
	autolink     = regexp.MustCompile(`^<(?:[A-Za-z][A-Za-z0-9+.-]{1,31}:[^ \t\n<>]*|[A-Za-z0-9.!#$%&'*+/=?^_` + "`" + `{|}~-]+@[A-Za-z0-9.-]+)>`)
	declaration  = regexp.MustCompile(`(?s)^<(?:\?.*?\?>|!\[CDATA\[.*?\]\]>|![A-Za-z][^>]*>)`)
	linkLabel    = regexp.MustCompile(`^\[(?:\\(?s:.)|[^\[\]\\])*\]`)
	noteStart    = regexp.MustCompile(`^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*(\[\^([^\] \t]+)\]:)`)
	nextNote     = regexp.MustCompile(`^[ \t]*\[\^([^\] \t]+)\]:`)
	continuation = regexp.MustCompile(`^[ \t]*(?:>[ \t]*)*`)
	// 여는 울타리와 언어 이름까지
	fenceHead = regexp.MustCompile("(?:`{3,}|~{3,})[ \t]*[^ \t]*")
	// 목록의 체크박스. 같은 이름의 링크 정의가 있어도 링크를 부르지 않는다
	checkbox = regexp.MustCompile(`(?m)^(?:[ \t]*>)*[ \t]*(?:(?:[-*+]|[0-9]{1,9}[.)])[ \t]+)+(\[[ \txX]\])(?:[ \t]|$)`)
)

// segment는 화면에서 함께 읽히는 글이다. 줄마다 인용 표시와 들여쓰기를 뗐다. at은 글자마다의 원래 자리다.
type segment struct {
	text []byte
	at   []int
	note bool // 각주 안이다
}

func (s *segment) add(text string, from, to int) {
	for i := from; i < to; i++ {
		s.text, s.at = append(s.text, text[i]), append(s.at, i)
	}
}

// from은 segment의 [i, j)에 해당하는 원래 글의 구간이다.
func (s *segment) from(i, j int) span { return span{s.at[i], s.at[j-1] + 1} }

// segments는 문단과 HTML 블록을 하나씩 모은다. 표의 줄은 칸마다 나눈다. raw면 HTML 블록만, 아니면 그 밖의 글만 모은다.
func segments(text string, lines []textLine, raw bool) []segment {
	var out []segment
	for n := 0; n < len(lines); {
		first := lines[n]
		if first.raw != raw || !raw && first.kind != lineProse {
			n++
			continue
		}
		var s segment
		s.note = first.note
		s.add(text, first.start+len(blockPrefix.FindString(text[first.start:first.end])), first.end)
		row := func(i int) bool { return i < len(lines) && lines[i].table }
		if !raw && (row(n) || row(n+1)) {
			out = append(out, cells(s)...)
			n++
			continue
		}
		for n++; n < len(lines) && lines[n].join && lines[n].raw == raw && !row(n) && !row(n+1); n++ {
			l := lines[n]
			s.add(text, l.start-1, l.start) // 앞줄의 줄바꿈
			s.add(text, l.start+len(continuation.FindString(text[l.start:l.end])), l.end)
		}
		out = append(out, s)
	}
	return out
}

// cells는 표의 한 줄을 `\|`가 아닌 `|`에서 나눈다. 코드 안의 `|`도 칸을 나눈다.
func cells(row segment) []segment {
	var out []segment
	from := 0
	for i := 0; i <= len(row.text); i++ {
		if i == len(row.text) || row.text[i] == '|' && (i == 0 || row.text[i-1] != '\\') {
			out = append(out, segment{row.text[from:i], row.at[from:i], row.note})
			from = i + 1
		}
	}
	return out
}

// scanMarkup은 글의 태그, 링크, 각주 부르기를 읽는다. defined는 링크 정의가 있는 이름이다. text는 줄바꿈을 LF로 맞춘 글이다.
func scanMarkup(text string, lines []textLine, defined map[string]bool) markup {
	var m markup
	for _, s := range segments(text, lines, false) {
		m.inline(&s, defined)
	}
	for _, s := range segments(text, lines, true) {
		m.block(&s)
	}
	// 여는 울타리의 언어 이름 뒤 글은 화면에 나오지 않는다
	for _, l := range lines {
		if l.kind != lineOpens || l.raw {
			continue
		}
		if head := fenceHead.FindStringIndex(text[l.start:l.end]); head != nil && !blank(text[l.start+head[1]:l.end]) {
			m.hidden = append(m.hidden, span{l.start + head[1], l.end})
		}
	}
	return m
}

type bracket struct {
	at            int // `[`의 자리
	image, active bool
}

// inline은 문단 하나를 앞에서부터 읽는다. 코드, 태그, 자동 링크가 링크보다 먼저 묶인다(CommonMark).
func (m *markup) inline(s *segment, defined map[string]bool) {
	text := string(s.text)
	var open []bracket
	drop := func(i, j int) {
		if j > i {
			m.hidden = append(m.hidden, s.from(i, j))
		}
	}
	// plain이면 뒤의 백틱이 코드를 여는지 알 수 없어 모두 글자로 본다. 코드로 잘못 보면 숨은 글이 남는다
	plain := false
	url := 0 // 여기까지의 맨 주소는 이미 봤다
	for i := 0; i < len(text); {
		rest := text[i:]
		switch {
		case rest[0] == '\\' && len(rest) > 1 && isPunct(rest[1]):
			i += 2
		case rest[0] == '`':
			n := backticks(rest)
			size := n
			if !plain && n <= maxBackticks {
				size = codeSize(rest, n)
			}
			// 짝이 없는 백틱 뒤에서는 GitHub이 같은 길이의 둘째 코드부터 글자로 읽는다
			plain = plain || size == n
			i += size
		case i >= url && (strings.HasPrefix(rest, "://") || strings.HasPrefix(rest, "www.")):
			// GitHub은 맨 주소를 빈칸이나 `<`까지 링크로 읽어 안의 백틱을 삼킬 수 있다
			end := strings.IndexAny(rest, " \t\n<")
			if end < 0 {
				end = len(rest)
			}
			plain = plain || strings.Contains(rest[:end], "`")
			url = i + end
			i += len("://")
		case strings.HasPrefix(rest, commentOpen):
			switch {
			case strings.HasPrefix(rest, "<!-->"):
				i += len("<!-->")
			case strings.HasPrefix(rest, "<!--->"):
				i += len("<!--->")
			default:
				if j := strings.Index(rest[len(commentOpen):], commentClose); j >= 0 {
					i += len(commentOpen) + j + len(commentClose)
				} else {
					i += len(commentOpen)
				}
			}
		case rest[0] == '<':
			if link := autolink.FindString(rest); link != "" {
				i += len(link)
			} else if tag := openTag.FindString(rest); tag != "" {
				m.html = append(m.html, s.from(i, i+len(tag)))
				m.tag(s, i, false)
				i += len(tag)
			} else if tag := closeTag.FindString(rest); tag != "" {
				i += len(tag)
			} else if other := declaration.FindString(rest); other != "" {
				m.html = append(m.html, s.from(i, i+len(other)))
				drop(i, i+len(other))
				i += len(other)
			} else {
				i++
			}
		case strings.HasPrefix(rest, "!["):
			open = append(open, bracket{i + 1, true, true})
			i += 2
		case rest[0] == '[':
			open = append(open, bracket{i, false, true})
			i++
		case rest[0] == ']' && len(open) > 0:
			b := open[len(open)-1]
			open = open[:len(open)-1]
			if !b.active {
				i++
				continue
			}
			label := text[b.at+1 : i]
			// 그림의 대체 글은 그림이 뜨면 화면에 나오지 않는다
			alt := func() {
				if b.image && spaced(label) {
					drop(b.at+1, i)
				}
			}
			end := 0
			if link, ok := readLink(text, i+1); ok {
				alt()
				switch {
				case spaced(text[link.address:link.addressEnd]):
					drop(link.address, link.end-1)
				default:
					drop(link.addressEnd, link.end-1) // 링크 제목
				}
				end = link.end
			} else if ref := linkLabel.FindString(text[i+1:]); len(ref) > 2 && defined[foldLabel(ref[1:len(ref)-1])] {
				alt()
				// 링크가 부르는 이름은 화면에 나오지 않는다. 빈칸이 있는 이름은 지운다
				if name := ref[1 : len(ref)-1]; spaced(name) && foldLabel(name) != foldLabel(label) {
					drop(i+1, i+1+len(ref))
				}
				end = i + 1 + len(ref)
			} else if defined[foldLabel(label)] {
				alt()
				end = i + 1
				if ref == "[]" {
					end += len(ref)
				}
			} else {
				if !b.image && !s.note && len(label) > 1 && label[0] == '^' && !spaced(label) {
					m.calls = append(m.calls, noteCall{foldLabel(label[1:]), s.at[i]})
				}
				i++
				continue
			}
			// 링크 안에는 링크가 없다. 바깥의 `[`는 글자가 된다
			if !b.image {
				for k := range open {
					open[k].active = open[k].active && open[k].image
				}
			}
			i = end
		default:
			i++
		}
	}
}

const maxParens = 32

// inlineLink는 `(`부터의 링크 주소와 제목이다. end는 `)`의 다음이다.
type inlineLink struct{ address, addressEnd, end int }

func readLink(s string, at int) (l inlineLink, ok bool) {
	if at >= len(s) || s[at] != '(' {
		return l, false
	}
	skip := func(i int) int {
		for i < len(s) && (s[i] == ' ' || s[i] == '\t' || s[i] == '\n') {
			i++
		}
		return i
	}
	// closing은 i부터 역슬래시 없는 end를 찾는다. stop의 글자가 먼저 나오면 -1이다
	closing := func(i int, end byte, stop string) int {
		for ; i < len(s); i++ {
			switch {
			case s[i] == '\\' && i+1 < len(s) && isPunct(s[i+1]):
				i++
			case s[i] == end:
				return i
			case strings.IndexByte(stop, s[i]) >= 0:
				return -1
			}
		}
		return -1
	}
	i := skip(at + 1)
	l.address = i
	if i < len(s) && s[i] == '<' {
		j := closing(i+1, '>', "<\n")
		if j < 0 {
			return l, false
		}
		i = j + 1
	} else {
		depth := 0
	address:
		for ; i < len(s); i++ {
			switch c := s[i]; {
			case c == '\\' && i+1 < len(s) && isPunct(s[i+1]):
				i++
			case c == '(':
				// GitHub은 괄호를 이보다 깊게 겹친 주소를 링크로 읽지 않는다
				if depth++; depth > maxParens {
					return l, false
				}
			case c == ')':
				if depth == 0 {
					break address
				}
				depth--
			case c <= ' ' || c == 0x7f:
				break address
			}
		}
		if depth != 0 {
			return l, false
		}
	}
	l.addressEnd = i
	if j := skip(i); j > i && j < len(s) && strings.IndexByte(`"'(`, s[j]) >= 0 {
		end, stop := s[j], ""
		if end == '(' {
			end, stop = ')', "("
		}
		k := closing(j+1, end, stop)
		if k < 0 || blankLine.MatchString(s[j:k]) {
			return l, false
		}
		i = k + 1
	}
	i = skip(i)
	if i >= len(s) || s[i] != ')' {
		return l, false
	}
	l.end = i + 1
	return l, true
}

// spaced는 빈칸이 있는지다. 전각 빈칸 같은 유니코드 빈칸도 센다. 빈칸 없이 이은 글은 경로나 이름과 가를 수 없어 남긴다.
func spaced(s string) bool { return strings.IndexFunc(s, unicode.IsSpace) >= 0 }

func htmlSpace(c byte) bool {
	return c == ' ' || c == '\t' || c == '\n' || c == '\f' || c == '\r'
}

// tag는 i의 `<`에서 연 태그를 HTML처럼 읽어 남기지 않을 속성을 지운다. end면 닫는 태그라 모두 지운다. 태그의 다음 자리를 낸다.
func (m *markup) tag(s *segment, i int, end bool) int {
	text := s.text
	at := i + 1
	if end {
		at++
	}
	until := func(stop string) {
		for at < len(text) && !htmlSpace(text[at]) && strings.IndexByte(stop, text[at]) < 0 {
			at++
		}
	}
	space := func() {
		for at < len(text) && htmlSpace(text[at]) {
			at++
		}
	}
	until("/>")
	for {
		from := at
		for at < len(text) && (htmlSpace(text[at]) || text[at] == '/') {
			at++
		}
		if at >= len(text) {
			return at
		}
		if text[at] == '>' {
			return at + 1
		}
		name := at
		at++
		until("/>=")
		named := strings.ToLower(string(text[name:at]))
		done := at
		value := ""
		space()
		if at < len(text) && text[at] == '=' {
			at++
			space()
			if at < len(text) && (text[at] == '"' || text[at] == '\'') {
				quote := text[at]
				at++
				start := at
				for at < len(text) && text[at] != quote {
					at++
				}
				value = string(text[start:at])
				at = min(at+1, len(text))
			} else {
				start := at
				until(">")
				value = string(text[start:at])
			}
			done = at
		}
		at = done
		if end || !slices.Contains(shownAttributes, named) || spaced(value) {
			m.hidden = append(m.hidden, s.from(from, done))
		}
	}
}

// block은 HTML 블록이다. 적은 HTML이 그대로 화면의 HTML이 된다.
func (m *markup) block(s *segment) {
	text := string(s.text)
	letter := func(i int) bool {
		return i < len(text) && ('a' <= text[i] && text[i] <= 'z' || 'A' <= text[i] && text[i] <= 'Z')
	}
	for i := 0; i < len(text); {
		rest := text[i:]
		switch {
		case strings.HasPrefix(rest, commentOpen):
			// 주석은 markdownComments가 지운다
			j := strings.Index(rest[2:], commentClose)
			if j < 0 {
				return
			}
			i += 2 + j + len(commentClose)
		case rest[0] == '<' && letter(i+1):
			i = m.tag(s, i, false)
		case strings.HasPrefix(rest, "</") && letter(i+2):
			i = m.tag(s, i, true)
		case strings.HasPrefix(rest, "<!") || strings.HasPrefix(rest, "<?") || strings.HasPrefix(rest, "</"):
			// HTML은 `>`까지를 주석으로 읽는다
			size := strings.IndexByte(rest, '>') + 1
			if size == 0 {
				size = len(rest)
			}
			m.hidden = append(m.hidden, s.from(i, i+size))
			i += size
		default:
			i++
		}
	}
}

// hiddenNotes는 화면에 나오지 않는 각주의 줄이다. 부르지 않는 각주와 이름이 같은 둘째 각주다.
// called는 각주 밖의 화면에 나오는 자리에서 부른 이름이다. 다른 각주 안에서만 부른 각주도 지운다.
func hiddenNotes(text string, lines []textLine, called map[string]bool) []span {
	var out []span
	seen := map[string]bool{}
	hidden := false
	for _, l := range lines {
		if !l.note {
			hidden = false
			continue
		}
		line := text[l.start:l.end]
		from := 0
		if head := noteStart.FindStringSubmatchIndex(line); head != nil && l.kind == lineProse {
			from, hidden = head[2], false
			// 한 줄에 겹쳐 연 각주는 하나라도 화면에 없으면 지운다
			for label, rest := line[head[4]:head[5]], line[head[3]:]; ; {
				name := foldLabel(label)
				hidden = hidden || !called[name] || seen[name]
				seen[name] = true
				next := nextNote.FindStringSubmatch(rest)
				if next == nil {
					break
				}
				label, rest = next[1], rest[len(next[0]):]
			}
		}
		if hidden && from < len(line) {
			out = append(out, span{l.start + from, l.end})
		}
	}
	return out
}

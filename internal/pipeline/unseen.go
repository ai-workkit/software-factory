package pipeline

import (
	"bytes"
	"cmp"
	"regexp"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"

	"golang.org/x/text/cases"
)

// GitHub 화면에 나오지 않지만 주석, 보이지 않는 문자, 링크 정의가 아닌 것을 찾는다(SPEC §5).
// 링크 제목, 빈칸이 든 링크·그림의 주소, 빈칸이 든 그림의 대체 글, HTML 태그의 속성, `<? ?>` 같은 주석 밖의 HTML,
// 코드 블록 머리의 언어 이름 뒤 글, 부르지 않는 각주와 이름이 같은 둘째 각주, 표의 머리글보다 많은 칸이다.
// 코드 블록의 언어 이름, HTML 태그 이름, 각주 이름은 유니코드 빈칸에서 끝난 것으로 본다.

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
	openTag  = regexp.MustCompile(`^<[A-Za-z][A-Za-z0-9-]*(?:[ \t\n]+[A-Za-z_:][A-Za-z0-9_.:-]*(?:[ \t\n]*=[ \t\n]*(?:[^ \t\n"'=<>` + "`" + `]+|'[^']*'|"[^"]*"))?)*[ \t\n]*/?>`)
	closeTag = regexp.MustCompile(`^</[A-Za-z][A-Za-z0-9-]*[ \t\n]*>`)
	autolink = regexp.MustCompile(`^<(?:[A-Za-z][A-Za-z0-9+.-]{1,31}:[^ \t\n<>]*|[A-Za-z0-9.!#$%&'*+/=?^_` + "`" + `{|}~-]+@[A-Za-z0-9.-]+)>`)
	// 화면에서도 `<!` 선언인 것이 확실한 꼴
	upperDeclaration = regexp.MustCompile(`^<![A-Z]+[ \t\n]`)
	declaration      = regexp.MustCompile(`(?s)^<(?:\?.*?\?>|!\[CDATA\[.*?\]\]>|![A-Za-z][^>]*>)`)
	linkLabel        = regexp.MustCompile(`^\[(?:\\(?s:.)|[^\[\]\\])*\]`)
	noteStart        = regexp.MustCompile(`^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*(\[\^([^\] \t]+)\]:)`)
	nextNote         = regexp.MustCompile(`^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*\[\^([^\] \t]+)\]:`)
	continuation     = regexp.MustCompile(`^[ \t]*(?:>[ \t]*)*`)
	// 여는 울타리. 뒤의 첫 낱말이 언어 이름이다
	fenceHead = regexp.MustCompile("(?:`{3,}|~{3,})[ \t]*")
	// 목록의 체크박스. 같은 이름의 링크 정의가 있어도 링크를 부르지 않는다
	checkbox = regexp.MustCompile(`(?m)^(?:[ \t]*>)*[ \t]*(?:(?:[-*+]|[0-9]{1,9}[.)])[ \t]+)+(\[[ \txX]\])(?:[ \t]|$)`)
)

// segment는 화면에서 함께 읽히는 글이다. 줄마다 인용 표시와 들여쓰기를 뗐다. at은 글자마다의 원래 자리다.
type segment struct {
	text []byte
	at   []int
	note bool // 각주 안이다
}

func (s *segment) add(text string, skip []span, from, to int) {
	// skip은 겹치지 않고 앞에서부터다
	n, _ := slices.BinarySearchFunc(skip, from, func(p span, at int) int { return cmp.Compare(p.end, at+1) })
	for i := from; i < to; i++ {
		for n < len(skip) && skip[n].end <= i {
			n++
		}
		if n == len(skip) || i < skip[n].start {
			s.text, s.at = append(s.text, text[i]), append(s.at, i)
		}
	}
}

// from은 segment의 [i, j)에 해당하는 원래 글의 구간이다.
func (s *segment) from(i, j int) span { return span{s.at[i], s.at[j-1] + 1} }

// segments는 문단과 HTML 블록을 하나씩 모은다. 표의 줄은 칸마다 나눈다. raw면 HTML 블록만, 아니면 그 밖의 글만 모은다.
// skip은 읽지 않는 구간이다. extra는 표의 머리글보다 많아 화면에 나오지 않는 칸이다.
func segments(text string, lines []textLine, raw bool, skip []span) (out []segment, extra []span) {
	shown := 0 // 읽고 있는 표의 머리글 칸 수
	for n := 0; n < len(lines); {
		first := lines[n]
		if first.raw != raw || !raw && first.kind != lineProse {
			n++
			continue
		}
		var s segment
		s.note = first.note
		s.add(text, skip, first.start+len(blockPrefix.FindString(text[first.start:first.end])), first.end)
		row := func(i int) bool { return i < len(lines) && lines[i].table }
		if !raw && (row(n) || row(n+1)) {
			if !row(n) {
				shown = columns(string(s.text))
			}
			found, rest := cells(s, shown)
			out, extra = append(out, found...), append(extra, rest...)
			n++
			continue
		}
		for n++; n < len(lines) && lines[n].join && lines[n].raw == raw && !row(n) && !row(n+1); n++ {
			l := lines[n]
			s.add(text, skip, l.start-1, l.start) // 앞줄의 줄바꿈
			s.add(text, skip, l.start+len(continuation.FindString(text[l.start:l.end])), l.end)
		}
		out = append(out, s)
	}
	return out, extra
}

// cells는 표의 한 줄을 `\|`가 아닌 `|`에서 나눈다. 코드 안의 `|`도 칸을 나눈다.
// shown칸까지가 화면에 나온다. 그 뒤에 글이 있으면 extra로 낸다.
func cells(row segment, shown int) (out []segment, extra []span) {
	// 줄을 여는 `|`는 칸을 나누지 않는다
	lead := len(row.text) - len(bytes.TrimLeft(row.text, " \t"))
	from := 0
	if lead < len(row.text) && row.text[lead] == '|' {
		from = lead + 1
	}
	for i := from; i <= len(row.text); i++ {
		if i < len(row.text) && (row.text[i] != '|' || i > 0 && row.text[i-1] == '\\') {
			continue
		}
		out = append(out, segment{row.text[from:i], row.at[from:i], row.note})
		from = i + 1
		if len(out) == shown && i < len(row.text) {
			end := len(bytes.TrimRight(row.text, " \t"))
			if len(bytes.Trim(row.text[from:], " \t|")) > 0 {
				extra = append(extra, row.from(from, end))
			}
			break
		}
	}
	return out, extra
}

// noteHead는 각주를 여는 줄에서 연 각주 이름의 자리다. 한 줄에 겹쳐 열 수 있다.
func noteHead(line string) []span {
	head := noteStart.FindStringSubmatchIndex(line)
	if head == nil {
		return nil
	}
	labels := []span{{head[4], head[5]}}
	for at := head[3]; ; {
		next := nextNote.FindStringSubmatchIndex(line[at:])
		if next == nil {
			return labels
		}
		labels = append(labels, span{at + next[2], at + next[3]})
		at += next[1]
	}
}

// unfolded는 유니코드의 대소문자 접기에는 있지만 GitHub은 접지 않는 새 글자다.
var unfolded = &unicode.RangeTable{
	R16: []unicode.Range16{{0x1c89, 0x1c89, 1}, {0x1c90, 0x1cbf, 1}, {0x2c2f, 0x2c2f, 1}, {0xa7b8, 0xa7f5, 1}},
	R32: []unicode.Range32{{0x10570, 0x10595, 1}, {0x10d50, 0x10d65, 1}, {0x16e40, 0x16e5f, 1}, {0x16ea0, 0x16eb8, 1}},
}

// foldCase는 각주와 링크의 이름을 비교하는 꼴이다. GitHub처럼 유니코드 전체 대소문자 접기를 한다(`ß`와 `SS`는 같은 이름이다).
// 각주의 부름, 정의, 둘째 정의와 링크의 부름, 정의를 모두 이것으로 비교한다.
func foldCase(label string) string {
	fold := cases.Fold()
	var b strings.Builder
	for _, r := range label {
		switch {
		case unicode.Is(unfolded, r):
			b.WriteRune(r)
		case unicode.Is(unicode.Cherokee, r):
			// cases.Fold는 체로키 글자의 대문자와 소문자를 서로 바꿔 같은 이름이 달라진다
			b.WriteRune(unicode.ToUpper(r))
		default:
			b.WriteString(fold.String(string(r)))
		}
	}
	return b.String()
}

// openedNotes는 블록을 읽는 코드가 이 줄에서 연 각주의 이름 자리다. 각주를 열지 않은 줄의 같은 글은 이름이 아니다.
// 이름 모으기, 부른 이름 판정, 둘째 정의 판정이 모두 이것을 쓴다.
func openedNotes(line string, l textLine) []span {
	labels := noteHead(line)
	return labels[:min(l.noted, len(labels))]
}

// noteNames는 글에 있는 각주의 이름이다.
func noteNames(text string, lines []textLine) map[string]bool {
	names := map[string]bool{}
	for _, l := range lines {
		line := text[l.start:l.end]
		for _, label := range openedNotes(line, l) {
			names[foldCase(line[label.start:label.end])] = true
		}
	}
	return names
}

// maxLabel은 GitHub이 링크 정의의 이름으로 읽는 가장 긴 길이다.
const maxLabel = 1000

// readAsDefinitions는 GitHub이 링크 정의로 읽는 것이 확실해 인라인 표기를 읽을 때 빼는 구간이다.
// 정의는 문단의 첫머리나 다른 정의 바로 뒤에서만 읽힌다. 문단 가운데와 표의 같은 글은 화면에 나오므로 뺄 수 없다.
func readAsDefinitions(text string, lines []textLine, defs []linkDefinition) []span {
	var out []span
	n, end := 0, -1
	for _, d := range defs {
		for n+1 < len(lines) && lines[n+1].start <= d.start {
			n++
		}
		l := lines[n]
		header := n+1 < len(lines) && lines[n+1].table
		if l.kind != lineProse || l.raw || l.table || header || l.join && end != l.start-1 {
			continue
		}
		if len(d.label) > maxLabel || !destination(d.destination) {
			continue
		}
		// 여러 줄인 정의는 한 문단 안에 있어야 한다. 제목이나 목록이 끊으면 정의가 아니다
		cut := false
		for k := n + 1; k < len(lines) && lines[k].start < d.end; k++ {
			cut = cut || !lines[k].join || lines[k].table
		}
		// 같은 문단의 뒤쪽 줄이 표의 머리가 되면 GitHub은 앞줄의 정의를 읽지 않는다
		k := n + 1
		for k < len(lines) && lines[k].join && !lines[k].table {
			k++
		}
		if cut || k < len(lines) && lines[k].table {
			continue
		}
		out, end = append(out, d.span), d.end
	}
	return out
}

// destination은 정의의 주소를 GitHub도 주소로 읽는지다. 짝 없는 `)`나 너무 깊은 괄호가 있으면 아니다.
func destination(address string) bool {
	if strings.HasPrefix(address, "<") {
		return true
	}
	depth := 0
	for i := 0; i < len(address); i++ {
		switch c := address[i]; {
		case c == '\\' && i+1 < len(address) && isPunct(address[i+1]):
			i++
		case c == '(':
			depth++
		case c == ')':
			depth--
		}
		if depth < 0 || depth > maxParens {
			return false
		}
	}
	return true
}

// reading은 인라인 표기를 읽는 한 가지 방식이다. GitHub이 어떻게 읽는지 확실하지 않은 것은 방식마다 다르게 읽는다.
type reading struct {
	defined map[string]bool // 링크 정의가 있는 것으로 보는 이름
	ticks   tickRule
}

type tickRule int

const (
	ticksPlain   tickRule = iota // 짝 없는 백틱 뒤의 백틱은 모두 글자다
	ticksCode                    // GitHub의 짝 찾기를 그대로 따른다
	ticksSwallow                 // ticksCode에 더해 맨 주소가 안의 백틱을 삼킨다
)

// readings는 문단을 읽는 방식 전부다. 어느 한 방식에서든 화면에 없는 글은 지우고, 모든 방식에서 부른 각주만 부른 것으로 본다.
// 정의로 보이는 글을 GitHub이 정의로 읽지 않을 수 있어, 정의가 하나도 없다고 보고도 읽는다.
func readings(defined map[string]bool) []reading {
	var out []reading
	for _, names := range []map[string]bool{defined, nil} {
		for _, ticks := range []tickRule{ticksPlain, ticksCode, ticksSwallow} {
			out = append(out, reading{names, ticks})
		}
		if len(defined) == 0 {
			break
		}
	}
	return out
}

// scanMarkup은 글의 태그, 링크, 각주 부르기를 읽는다. defs는 링크 정의, defined는 그 이름이다. text는 줄바꿈을 LF로 맞춘 글이다.
func scanMarkup(text string, lines []textLine, defs []linkDefinition, defined map[string]bool) markup {
	var m markup
	// 링크 정의로 읽힌 구간은 빼고 읽는다
	prose, extra := segments(text, lines, false, readAsDefinitions(text, lines, defs))
	m.hidden = extra
	notes := noteNames(text, lines)
	ways := readings(defined)
	for _, s := range prose {
		var calls []noteCall
		for n, way := range ways {
			found := m.inline(&s, way, notes)
			if n == 0 {
				calls = found
				continue
			}
			// 둘 다 앞에서부터다
			both := calls[:0]
			for _, c := range calls {
				for len(found) > 0 && found[0].at < c.at {
					found = found[1:]
				}
				if len(found) > 0 && found[0] == c {
					both = append(both, c)
				}
			}
			calls = both
		}
		m.calls = append(m.calls, calls...)
	}
	blocks, _ := segments(text, lines, true, nil)
	for _, s := range blocks {
		m.block(&s)
	}
	// 여는 울타리의 언어 이름 뒤 글은 화면에 나오지 않는다
	for _, l := range lines {
		if l.kind != lineOpens || l.raw {
			continue
		}
		head := fenceHead.FindStringIndex(text[l.start:l.end])
		if head == nil {
			continue
		}
		from := l.start + head[1]
		if name := strings.IndexFunc(text[from:l.end], unicode.IsSpace); name >= 0 && !blank(text[from+name:l.end]) {
			m.hidden = append(m.hidden, span{from + name, l.end})
		}
	}
	return m
}

type bracket struct {
	at    int // `[`의 자리
	image bool
	cut   int // 안에서 글자가 아닌 것(줄바꿈, 코드, 태그, 링크)이 처음 나온 자리. 없으면 -1
}

// noteCaret은 각주 부르기를 여는 `^`의 꼴이다. 역슬래시나 문자 참조로 적어도 GitHub은 각주로 읽는다.
var noteCaret = regexp.MustCompile(`^(?:\\?\^|&(?:#0*94|#[xX]0*5[eE]|Hat);)`)

// codeTicks는 GitHub이 백틱의 짝을 찾는 방식이다. 끝까지 찾지 못한 적이 있으면 그때 기억한 자리로만 다시 찾는다.
type codeTicks struct {
	seen    [maxBackticks + 1]int // 길이마다 마지막으로 본 묶음의 자리
	scanned bool
}

// size는 i에서 연 길이 n의 코드의 길이다. 코드가 아니면 n이다.
func (c *codeTicks) size(text string, i, n int) int {
	if n > maxBackticks || c.scanned && c.seen[n] <= i+n {
		return n
	}
	for at := i + n; at < len(text); {
		j := strings.IndexByte(text[at:], '`')
		if j < 0 {
			break
		}
		at += j
		m := backticks(text[at:])
		if m <= maxBackticks {
			c.seen[m] = at
		}
		at += m
		if m == n {
			return at - i
		}
	}
	c.scanned = true
	return n
}

// inline은 문단 하나를 앞에서부터 읽고 화면에 나오는 각주 부르기를 낸다. 코드, 태그, 자동 링크가 링크보다 먼저 묶인다(CommonMark).
func (m *markup) inline(s *segment, way reading, notes map[string]bool) (calls []noteCall) {
	text := string(s.text)
	defined := way.defined
	var open []bracket
	noLinks := false // 링크를 만든 뒤 새 `[`가 열리기 전에는 링크를 만들지 않는다(cmark-gfm의 no_link_openers)
	drop := func(i, j int) {
		if j > i {
			m.hidden = append(m.hidden, s.from(i, j))
		}
	}
	// node는 i에 글자가 아닌 것이 있다고 적는다
	node := func(i int) {
		for k := len(open) - 1; k >= 0 && open[k].cut < 0; k-- {
			open[k].cut = i
		}
	}
	// plain이면 뒤의 백틱이 코드를 여는지 알 수 없어 모두 글자로 본다. 코드로 잘못 보면 숨은 글이 남는다
	plain := false
	var code codeTicks
	url := 0 // 여기까지의 맨 주소는 이미 봤다
	for i := 0; i < len(text); {
		rest := text[i:]
		switch {
		case strings.HasPrefix(rest, "\\\n"):
			node(i)
			i += 2
		case rest[0] == '\n':
			node(i)
			i++
		case rest[0] == '\\' && len(rest) > 1 && isPunct(rest[1]):
			i += 2
		case rest[0] == '`':
			n := backticks(rest)
			size := n
			switch {
			case way.ticks != ticksPlain:
				size = code.size(text, i, n)
			case !plain && n <= maxBackticks:
				size = codeSize(rest, n)
			}
			// 짝이 없는 백틱 뒤에서는 GitHub이 같은 길이의 둘째 코드부터 글자로 읽는다
			plain = plain || size == n
			if size > n {
				node(i)
			}
			i += size
		case i >= url && (strings.HasPrefix(rest, "://") || strings.HasPrefix(rest, "www.")):
			// GitHub은 맨 주소를 빈칸이나 `<`까지 링크로 읽어 안의 백틱을 삼킬 수 있다. 대괄호 안에서는 읽지 않는다
			end := strings.IndexAny(rest, " \t\n<")
			if end < 0 {
				end = len(rest)
			}
			plain = plain || strings.Contains(rest[:end], "`")
			url = i + end
			host := rest[strings.IndexAny(rest, "/.")+1:]
			host = strings.TrimLeft(host, "/")
			if way.ticks == ticksSwallow && len(open) == 0 && domainStart(host) && linkedScheme(text[:i], rest) {
				i += end
			} else {
				i += len("://")
			}
		case strings.HasPrefix(rest, commentOpen):
			size := inlineComment(rest)
			if size > len(commentOpen) {
				node(i)
				// 화면의 HTML은 첫 `-->`에서 주석을 닫는다. 그 뒤는 HTML로 읽힌다
				if j := strings.Index(rest[2:size], commentClose); j >= 0 {
					if from := i + 2 + j + len(commentClose); from < i+size {
						m.block(&segment{s.text[from : i+size], s.at[from : i+size], s.note})
					}
				}
			}
			i += size
		case rest[0] == '<':
			size := 1
			if link := autolink.FindString(rest); link != "" {
				size = len(link)
			} else if tag := openTag.FindString(rest); tag != "" {
				m.html = append(m.html, s.from(i, i+len(tag)))
				m.tag(s, i, false)
				size = len(tag)
			} else if tag := closeTag.FindString(rest); tag != "" {
				size = len(tag)
			} else if other := declaration.FindString(rest); other != "" {
				m.html = append(m.html, s.from(i, i+len(other)))
				drop(i, i+len(other))
				// GitHub은 `<!` 뒤가 대문자 이름과 빈칸이 아니면 글자로 읽을 수 있다. 그러면 안의 `[`가 링크를 연다
				if !strings.HasPrefix(other, "<!") || strings.HasPrefix(other, "<![CDATA[") || upperDeclaration.MatchString(other) {
					size = len(other)
				}
			}
			if size > 1 {
				node(i)
			}
			i += size
		case strings.HasPrefix(rest, "![") && !strings.HasPrefix(rest, "![^"): // `![^`는 그림이 아니라 `!` 뒤의 `[^`다
			open = append(open, bracket{i + 1, true, -1})
			i += 2
		case rest[0] == '[':
			open = append(open, bracket{i, false, -1})
			noLinks = false
			i++
		case rest[0] == ']' && len(open) > 0:
			b := open[len(open)-1]
			open = open[:len(open)-1]
			if !b.image && noLinks {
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
				// GitHub은 `[^` 뒤에서 글자가 이어지는 데까지만 각주 이름으로 읽고 `]`까지의 나머지는 내지 않는다
				read := label
				if b.cut >= 0 {
					read = text[b.at+1 : b.cut]
					if text[b.cut] == '\n' {
						read = strings.TrimRight(read, " \t\v\f\r")
					}
				}
				if caret := noteCaret.FindString(read); caret != "" && (len(read) > len(caret) || b.cut >= 0) {
					if b.cut >= 0 {
						drop(b.at+1+len(read), i)
					}
					node(b.at) // 각주 부르기도 글자가 아니다
					if written := read[len(caret):]; written != "" && !strings.ContainsAny(written, " \t") {
						name := foldCase(written)
						// 각주 이름의 유니코드 빈칸 뒤 글은 화면에 나오지 않는다. 각주가 없으면 글자 그대로 보인다
						if at := strings.IndexFunc(read, unicode.IsSpace); at >= 0 && notes[name] {
							drop(b.at+1+at, b.at+1+len(read))
						}
						if !b.image && !s.note {
							calls = append(calls, noteCall{name, s.at[i]})
						}
					}
				}
				i++
				continue
			}
			// 링크 안에는 링크가 없다
			if b.image {
				node(b.at - 1)
			} else {
				noLinks = true
				node(b.at)
			}
			i = end
		default:
			i++
		}
	}
	return calls
}

// domainStart는 맨 주소의 호스트가 될 수 있는 글자로 시작하는지다. 아니면 GitHub은 주소로 읽지 않는다.
func domainStart(s string) bool {
	r, _ := utf8.DecodeRuneInString(s)
	return unicode.IsLetter(r) || unicode.IsDigit(r)
}

// linkedScheme은 GitHub이 맨 주소로 읽는 시작인지다. before는 `://`나 `www.` 앞의 글이다.
func linkedScheme(before, rest string) bool {
	return strings.HasPrefix(rest, "www.") || strings.HasSuffix(before, "http") || strings.HasSuffix(before, "https") || strings.HasSuffix(before, "ftp")
}

// inlineComment는 문장 안에서 `<!--`로 연 주석의 길이다. 주석이 아니면 `<!--`의 길이다.
// GitHub은 안의 `-`를 뒤의 글자와 묶어 읽어, `--->`처럼 끝이 어긋나면 닫은 것으로 보지 않는다.
func inlineComment(s string) int {
	for _, whole := range []string{"<!-->", "<!--->"} {
		if strings.HasPrefix(s, whole) {
			return len(whole)
		}
	}
	for i := len(commentOpen); i+1 < len(s); i++ {
		switch {
		case s[i] != '-':
		case s[i+1] != '-':
			i++
		case i+2 < len(s) && s[i+2] == '>':
			return i + len(commentClose)
		default:
			i += 2
		}
	}
	return len(commentOpen)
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
	name := at
	until("/>")
	// 태그 이름의 유니코드 빈칸 뒤 글은 화면에 나오지 않는다
	if space := bytes.IndexFunc(text[name:at], unicode.IsSpace); space >= 0 {
		m.hidden = append(m.hidden, s.from(name+space, at))
	}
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
// 남는 각주도 이름의 유니코드 빈칸 뒤 글은 지운다.
// called는 각주 밖의 화면에 나오는 자리에서 부른 이름이다. 다른 각주 안에서만 부른 각주도 지운다.
// 각주는 겹쳐 열린다. 줄의 글은 가장 안쪽 각주의 것이다. 이름이 같으면 GitHub은 먼저 닫힌 각주를 내므로 안쪽이 바깥을 이긴다.
func hiddenNotes(text string, lines []textLine, called map[string]bool) []span {
	var names []string // 각주마다의 이름
	first := map[string]int{}
	var open []int
	closeTo := func(depth int) {
		for len(open) > depth {
			n := open[len(open)-1]
			open = open[:len(open)-1]
			if _, ok := first[names[n]]; !ok {
				first[names[n]] = n
			}
		}
	}
	type noteLine struct {
		labels []span // 이 줄에서 연 각주의 이름 자리
		notes  []int  // 그 각주
		inner  int    // 가장 안쪽 각주. 각주 밖이면 -1
	}
	read := make([]noteLine, len(lines))
	for i, l := range lines {
		labels := openedNotes(text[l.start:l.end], l)
		closeTo(l.depth - len(labels))
		r := noteLine{labels: labels, inner: -1}
		for _, label := range labels {
			names = append(names, foldCase(text[l.start+label.start:l.start+label.end]))
			open = append(open, len(names)-1)
			r.notes = append(r.notes, len(names)-1)
		}
		if len(open) > 0 {
			r.inner = open[len(open)-1]
		}
		read[i] = r
	}
	closeTo(0)
	shown := func(n int) bool { return called[names[n]] && first[names[n]] == n }

	var out []span
	for i, l := range lines {
		r := read[i]
		line := text[l.start:l.end]
		for k, label := range r.labels {
			if at := strings.IndexFunc(line[label.start:label.end], unicode.IsSpace); at >= 0 {
				out = append(out, span{l.start + label.start + at, l.start + label.end})
			}
			// 화면에 없는 바깥 각주는 머리만 지운다. 뒤의 글은 안쪽 각주의 것이다
			if !shown(r.notes[k]) && r.notes[k] != r.inner {
				out = append(out, span{l.start + label.start - len("[^"), l.start + label.end + len("]:")})
			}
		}
		if r.inner < 0 || shown(r.inner) {
			continue
		}
		from := 0
		if len(r.labels) > 0 {
			from = r.labels[len(r.labels)-1].start - len("[^")
		}
		if from < len(line) {
			out = append(out, span{l.start + from, l.end})
		}
	}
	return out
}

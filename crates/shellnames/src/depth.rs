//! 파서에 넘기기 전에 깊게 겹친 글을 걸러 낸다.
//! brush-parser는 재귀로 읽어서 깊은 글에서 스택을 넘겨 프로세스를 죽이고, 겹친 첨자에서는 한 겹마다 시간이 네 배쯤 는다.
//! 스택 넘침은 오류로 받을 수 없으므로 부르기 전에 본다.

/// 구문을 겹치는 것의 개수 상한. 2MiB 스택의 디버그 빌드가 견디는 깊이보다 작다.
const MAX_OPENERS: usize = 80;
/// 괄호와 `case`가 한꺼번에 열려 있는 깊이의 상한. 안쪽에 문법 오류가 있으면 파서가 되돌아가며 다시 읽어서
/// 한 겹마다 시간이 두 배(`(`)에서 네 배(`case`)로 는다.
const MAX_BACKTRACKING: usize = 10;
/// 대괄호가 한꺼번에 열려 있는 깊이의 상한. `a[a[1]]`처럼 겹친 첨자는 산술식에서 한 겹마다 시간이 네 배쯤 늘고,
/// 낱말에서는 스택을 쓴다.
const MAX_OPEN_BRACKETS: usize = 5;
/// `[[ ]]`가 있는 글에서 `&&`와 `||`의 개수 상한. `[[ ]]` 안에서는 하나마다 트리가 한 층 깊어진다.
const MAX_TEST_TERMS: usize = 2_000;
/// 산술식의 길이 상한(바이트). `1,1,1`처럼 이어지기만 해도 트리가 한쪽으로 깊어진다.
const MAX_ARITHMETIC_LEN: usize = 2_000;
/// 산술식에서 재귀하는 연산자의 개수 상한.
const MAX_OPERATORS: usize = 80;

/// 안에 다른 명령을 품는 셸 낱말이다.
const COMPOUND_WORDS: &[&str] = &["if", "while", "until", "for", "case", "select"];

/// 구문이 너무 깊을 수 있는 글인가. 따옴표나 짝을 따지지 않고 여는 것만 세므로 실제 깊이보다 작게 보지 않는다.
/// `$(`, `$((`, `${`는 brush-parser의 토크나이저가 깊이를 막으므로 세지 않는다. 그래야 치환이 많은 긴 글을 그대로 읽는다.
pub(crate) fn script_too_deep(script: &str) -> bool {
    let (mut before, mut prev) = (' ', ' ');
    let mut openers = 0usize;
    let (mut open_brackets, mut deepest_bracket) = (0usize, 0usize);
    for c in script.chars() {
        match c {
            '(' if (before, prev) == ('$', '(') => {}
            '(' | '{' | '!' if prev != '$' => openers += 1,
            '[' => {
                open_brackets += 1;
                deepest_bracket = deepest_bracket.max(open_brackets);
            }
            ']' => open_brackets = open_brackets.saturating_sub(1),
            _ => {}
        }
        (before, prev) = (prev, c);
    }
    openers += script
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| COMPOUND_WORDS.contains(w))
        .count();
    let terms = script.matches("&&").count() + script.matches("||").count();
    openers > MAX_OPENERS
        || deepest_bracket > MAX_OPEN_BRACKETS
        || backtracking_depth(script) > MAX_BACKTRACKING
        || (script.contains("[[") && terms > MAX_TEST_TERMS)
}

/// 괄호와 `case`가 한꺼번에 가장 많이 열린 개수. `case`의 갈래를 여는 `a)`는 괄호를 닫지 않는다.
/// 따옴표는 따지지 않으므로 따옴표 안의 괄호로 실제보다 얕게 볼 수 있다. 그때도 늦을 뿐 죽지는 않는다.
fn backtracking_depth(script: &str) -> usize {
    let mut open: Vec<char> = Vec::new();
    let mut deepest = 0;
    let mut word = String::new();
    for c in script.chars().chain([' ']) {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        match word.as_str() {
            "case" => open.push('c'),
            "esac" if open.last() == Some(&'c') => drop(open.pop()),
            _ => {}
        }
        word.clear();
        match c {
            '(' => open.push('('),
            ')' if open.last() == Some(&'(') => drop(open.pop()),
            _ => {}
        }
        deepest = deepest.max(open.len());
    }
    deepest
}

/// 산술식이 너무 깊을 수 있는가. 겹친 첨자는 `script_too_deep`이 먼저 거른다.
pub(crate) fn arithmetic_too_deep(expr: &str) -> bool {
    let operators = expr
        .chars()
        .filter(|c| matches!(c, '(' | '!' | '~' | '-' | '+' | '?' | '*' | '='))
        .count();
    expr.len() > MAX_ARITHMETIC_LEN || operators > MAX_OPERATORS
}

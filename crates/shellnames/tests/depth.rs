//! 깊게 겹친 글에서도 죽거나 멈추지 않는지 본다. 스택을 넘기면 시험 프로세스가 통째로 죽는다.

use shellnames::{command_names, dialect, Dialect};
use std::time::{Duration, Instant};

/// 셸 글이 겹치는 꼴이다. 여는 글, 안의 글, 닫는 글.
const NESTED: &[(&str, &str, &str)] = &[
    ("( ", "go vet", " )"),
    ("(", "go vet", ")"),
    ("{ ", "go vet", "; }"),
    ("if true; then ", "go vet", "; fi"),
    ("if a; then b; else ", "go vet", "; fi"),
    ("while a; do ", "go vet", "; done"),
    ("until a; do ", "go vet", "; done"),
    ("for i in 1; do ", "go vet", "; done"),
    ("case x in x) ", "go vet", ";; esac"),
    ("f() { ", "go vet", "; }"),
    ("echo $(", "go vet", ")"),
    ("echo ${x:-", "a", "}"),
    ("cat <(", "go vet", ")"),
    ("( echo $(true; ", "go vet", ") )"),
    ("( cat <(", "go vet", ") )"),
];

/// 산술식이 겹치는 꼴이다.
const ARITHMETIC: &[(&str, &str)] = &[
    ("(", ")"),
    ("- ", ""),
    ("!", ""),
    ("~", ""),
    ("a=", ""),
    ("1?1:", ""),
    ("1**", ""),
    ("a[", "]"),
    ("(a[", "])"),
    ("-a[1+", "]"),
];

fn nest(open: &str, body: &str, close: &str, n: usize) -> String {
    format!("{}{body}{}", open.repeat(n), close.repeat(n))
}

fn arithmetic(open: &str, close: &str, n: usize) -> String {
    format!("echo $(({}))", nest(open, "1", close, n))
}

fn read(script: &str) -> Dialect {
    let start = Instant::now();
    let note = dialect(script);
    let names = command_names(script);
    let took = start.elapsed();
    let head: String = script.chars().take(40).collect();
    assert!(took < Duration::from_secs(5), "{head:?}: {took:?}");
    if note == Dialect::Unreadable {
        assert!(names.is_empty(), "{head:?}: 읽지 못했는데 이름이 {names:?}");
    }
    note
}

#[test]
fn deep_scripts_are_unreadable_not_fatal() {
    for n in [400, 5_000] {
        for (open, body, close) in NESTED {
            assert_eq!(
                read(&nest(open, body, close, n)),
                Dialect::Unreadable,
                "{open:?} {n}겹"
            );
        }
        assert_eq!(
            read(&format!("[[ {} ]]", nest("( ", "-n a", " )", n))),
            Dialect::Unreadable
        );
        assert_eq!(
            read(&format!("[[ {} ]]", nest("! ", "-n a", "", n))),
            Dialect::Unreadable
        );
    }
    let n = 40_000;
    assert_eq!(read(&nest("echo a[", "1", "]", n)), Dialect::Unreadable);
    assert_eq!(read(&nest("a[", "1", "]=1 go", n)), Dialect::Unreadable);
    assert_eq!(
        read(&format!("[[ {}a ]]", "a && ".repeat(n))),
        Dialect::Unreadable
    );
    assert_eq!(
        read(&format!("[[ {}a ]]", "a || ".repeat(n))),
        Dialect::Unreadable
    );
    assert_eq!(
        read(&format!("echo $(({}1))", "1,".repeat(n))),
        Dialect::Unreadable
    );
}

#[test]
fn deep_arithmetic_is_unreadable_not_fatal() {
    for n in [400, 5_000] {
        for (open, close) in ARITHMETIC {
            assert_eq!(
                read(&arithmetic(open, close, n)),
                Dialect::Unreadable,
                "{open:?} {n}겹"
            );
        }
    }
    assert_eq!(read(&arithmetic("a[", "]", 14)), Dialect::Unreadable);
}

/// 상한 앞뒤의 깊이에서도 스택이 남아야 한다.
#[test]
fn every_depth_up_to_the_limit_survives() {
    for n in (1..=110).step_by(3) {
        for (open, body, close) in NESTED {
            read(&nest(open, body, close, n));
            // 구문의 상한과 산술식의 상한을 함께 다 쓰는 글
            read(&nest(
                open,
                "echo $((- - - - - - - - - - - - - - - - - - - - 1?1:1?1:1?1:1**1**1))",
                close,
                n,
            ));
        }
        for (open, close) in ARITHMETIC {
            read(&nest("( ", &arithmetic(open, close, n), " )", 70));
        }
    }
    // 나머지 상한의 바로 앞
    assert_ne!(
        read(
            &"a[1]=1
"
            .repeat(500)
        ),
        Dialect::Unreadable
    );
    assert_ne!(
        read(&format!("[[ {}a ]]", "a && ".repeat(2_000))),
        Dialect::Unreadable
    );
    assert_ne!(
        read(&format!("echo $(({}1))", "1,".repeat(999))),
        Dialect::Unreadable
    );
}

/// 안쪽에 문법 오류가 있는 글도 금방 끝난다. 파서가 되돌아가며 다시 읽는 꼴이다.
#[test]
fn broken_scripts_do_not_hang() {
    for n in [6, 10, 11, 30, 75] {
        for (open, _, close) in NESTED {
            read(&nest(open, "a", "", n));
            assert_eq!(
                read(&nest(open, "a ;; ;", close, n)) == Dialect::Unreadable,
                *open != "echo ${x:-" || n > 32,
                "{open:?} {n}겹"
            );
        }
        for open in [
            "(( ",
            "case x in (x) ",
            "( case x in x) ",
            "( a; ",
            "(case x in x) ((",
            "a[\"",
            "a[`",
            "a[1**\"",
            "a[$[~]",
        ] {
            read(&nest(open, "a", "", n));
        }
    }
}

/// 사람이 쓰는 깊이와 길이는 그대로 읽는다.
#[test]
fn ordinary_scripts_are_still_read() {
    for (open, body, close) in NESTED {
        assert_ne!(
            read(&nest(open, body, close, 5)),
            Dialect::Unreadable,
            "{open:?}"
        );
    }
    for (open, close) in ARITHMETIC {
        assert_eq!(
            read(&arithmetic(open, close, 3)),
            Dialect::Posix,
            "{open:?}"
        );
    }
    let flat = "case $a in x) (go vet);; y) b;; esac\n".repeat(30);
    assert_eq!(read(&flat), Dialect::Posix);
    let long = "x=$(go list ./...); echo \"${x}\" \"$((n + 1))\"\n".repeat(2_000);
    assert_eq!(read(&long), Dialect::Posix);
    assert_eq!(command_names(&long), ["go"]);
}

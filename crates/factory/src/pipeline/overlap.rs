//! 올리기 직전에, 열린 검토 요청과 올라온 브랜치가 같은 줄을 바꾸는 중인지 본다. 무엇이 나와도 막지 않는다.

use std::collections::HashSet;
use std::fmt::Display;
use std::time::Duration;

use super::Deps;
use crate::io::workspace::{Pushed, Workspace};
use crate::judge::overlap::{others, Changes, Near, Other, Overlaps, Places};
use crate::roles::{Cancel, RequestHead};

/// 확인 전체의 시간 상한이다. 넘으면 나머지를 「확인 못 함」으로 적고 올린다.
const LIMIT: Duration = Duration::from_secs(120);
/// 검토 요청이 없는 브랜치는 마지막 커밋이 이보다 오래되면 하는 중으로 보지 않는다.
const FRESH_SECONDS: i64 = 14 * 24 * 60 * 60;

impl Deps {
    pub(super) fn overlaps(&self, cx: &Cancel, id: &str, ws: &Workspace) -> Overlaps {
        let mut all = Overlaps::default();
        if let Err((what, why)) = self.look(&cx.within(LIMIT), id, ws, &mut all) {
            self.unseen(id, &mut all, what, &why);
        }
        all
    }

    /// 올린 글에는 무엇을 못 봤는지만 적고, 오류 글은 진행 로그에 남긴다.
    fn unseen(&self, id: &str, all: &mut Overlaps, what: &str, why: &dyn Display) {
        self.log
            .line(&format!("{id} 겹치는 변경 확인 못 함 ({what}): {why}"));
        all.unseen.push(what.into());
    }

    /// 오류는 더 볼 수 없는 것이고, 무엇을 못 봤는지와 까닭이다.
    fn look(
        &self,
        cx: &Cancel,
        id: &str,
        ws: &Workspace,
        all: &mut Overlaps,
    ) -> Result<(), (&'static str, String)> {
        let own = "올릴 변경의 줄을 읽지 못함";
        let diff = ws.own_edits(cx).map_err(|e| (own, e.to_string()))?;
        let mine = Changes::read(&diff).map_err(|e| (own, e))?;
        if mine.is_empty() {
            return Ok(());
        }
        let requests = match self.publisher.requests().map(|r| r.open_requests(cx)) {
            None => Vec::new(),
            Some(Ok(open)) => {
                if open.more {
                    let count = open.list.len();
                    let only = format!("열린 PR이 많아 최근에 바뀐 {count}개만 봄");
                    all.unseen.push(only);
                }
                open.list
            }
            Some(Err(e)) => {
                self.unseen(id, all, "열린 PR 목록을 읽지 못함", &e);
                Vec::new()
            }
        };
        let fetch = "원격의 브랜치를 받지 못함";
        let pushed = ws.fetch_branches(cx).map_err(|e| (fetch, e.to_string()))?;
        let find = |name: &str| pushed.iter().find(|p| p.name == name);
        let tip = find(&ws.base).ok_or_else(|| (fetch, format!("{}가 없음", ws.base)))?;

        let mut others_at: Vec<(Other, String)> = Vec::new();
        let (mut refs, mut outside, mut lost) = (Vec::new(), Vec::new(), Vec::new());
        let mut asked = HashSet::from([ws.base.as_str(), ws.branch.as_str()]);
        for request in &requests {
            let other = Other::Request(request.number);
            match &request.head {
                RequestHead::Branch(name) if *name == ws.branch => {}
                RequestHead::Branch(name) => {
                    asked.insert(name);
                    match find(name) {
                        Some(p) => others_at.push((other, p.sha.clone())),
                        None => lost.push(other),
                    }
                }
                RequestHead::Ref(name) => {
                    refs.push(name.as_str());
                    outside.push(other);
                }
            }
        }
        match ws.fetch_refs(cx, &refs) {
            Ok(shas) => others_at.extend(outside.into_iter().zip(shas)),
            Err(e) => {
                let id = format!("{id} 다른 저장소의 PR을 받지 못함");
                self.log.line(&format!("{id}: {e}"));
                lost.append(&mut outside);
            }
        }
        let since = (self.now)().timestamp().as_second() - FRESH_SECONDS;
        let fresh = |p: &&Pushed| !asked.contains(p.name.as_str()) && p.at >= since;
        let alone = pushed.iter().filter(fresh);
        others_at.extend(alone.map(|p| (Other::Branch(p.name.clone()), p.sha.clone())));

        let files = mine.files();
        let base = ws.edits_from_fork(cx, &tip.sha, &files);
        let base = base.map_err(|e| (own, e.to_string()))?;
        let mine = mine.on_base(&Changes::read(&base).map_err(|e| (own, e))?);
        let total = others_at.len();
        for (n, (other, sha)) in others_at.into_iter().enumerate() {
            if let Some(why) = cx.reason() {
                let left = total - n;
                let what = format!("시간 상한에 닿아 PR과 브랜치 {left}개를 보지 못함");
                self.unseen(id, all, &what, &why);
                break;
            }
            match nearby(cx, ws, &mine, &files, &tip.sha, &sha) {
                Ok(near) if near.is_empty() => {}
                Ok(near) => all.found.push((other, near)),
                Err(why) => {
                    let name = others([&other].into_iter());
                    self.log
                        .line(&format!("{id} {name}의 변경을 읽지 못함: {why}"));
                    lost.push(other);
                }
            }
        }
        if !lost.is_empty() {
            let list = others(lost.iter());
            all.unseen.push(format!("변경을 읽지 못함: {list}"));
        }
        Ok(())
    }
}

/// 커밋 `sha`의 변경에서 `mine`과 가까운 곳이다.
fn nearby(
    cx: &Cancel,
    ws: &Workspace,
    mine: &Places,
    files: &[&str],
    tip: &str,
    sha: &str,
) -> Result<Vec<Near>, String> {
    let text = |e: crate::io::workspace::WorkspaceError| e.to_string();
    // 역사가 이어지지 않는 브랜치(gh-pages 등)는 base의 줄을 바꾸는 것이 아니다
    let Some(fork) = ws.merge_base(cx, tip, sha).map_err(text)? else {
        return Ok(Vec::new());
    };
    let theirs = ws.edits(cx, &fork, sha, files).map_err(text)?;
    let theirs = Changes::read(&theirs)?;
    if theirs.is_empty() {
        return Ok(Vec::new());
    }
    let base = ws.edits(cx, &fork, tip, files).map_err(text)?;
    Ok(mine.near(&theirs.on_base(&Changes::read(&base)?)))
}

//! 버전 올리기 일감을 만든다. 맡길지는 사람이 정하므로 draft다. 고치는 일은 `run`이 한다.

use super::Deps;
use crate::judge::bump::Bump;
use crate::judge::outgoing::Masked;
use crate::roles::{Cancel, Created};

/// 버전 올리기 하나의 일감을 만든다. 끝나지 않은 같은 모듈의 일감이 있으면 만들지 않고 그 일감을 준다.
pub fn propose(
    cx: &Cancel,
    d: &Deps,
    bump: &Bump,
    advisories: &[String],
) -> Result<Created, Masked> {
    let title = d.mask(&bump.title());
    let body = d.mask(&bump.body(&d.repo.base, advisories));
    let made = d.tracker.create(cx, &title, &body);
    let made = made.map_err(|e| d.mask(&format!("{}의 일감 만들기: {e}", bump.module)))?;
    if made.created {
        let (title, id) = (title.as_str(), &made.id);
        d.notify(cx, &format!("{title} → 일감 {id} (draft)"));
    }
    Ok(made)
}

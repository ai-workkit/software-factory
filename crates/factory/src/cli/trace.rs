//! 끝난 실행을 저널에서 읽어 `trace.url`로 보낸다. 저널은 읽기만 하고 상태 폴더의 잠금을 쥐지 않는다.

use std::io::Write;

use super::status::read_journal;
use super::{base_name, print, Ended, Project, VERSION};
use crate::io::trace::{CursorFile, Receiver};
use crate::judge::trace::{request, Source};
use crate::roles::Cancel;

impl Project {
    /// 번호가 작은 실행부터 하나씩 보내고 그때마다 자리를 적는다. 실패하면 멈추고 다음에 그 실행부터 보낸다.
    pub(super) fn trace(&self, cx: &Cancel, out: &mut dyn Write) -> Result<(), Ended> {
        let t = &self.config.trace;
        if t.url.is_empty() {
            let none = "trace.url이 없어 보내지 않았습니다";
            return Ok(print(out, none, &self.masker)?);
        }
        t.checked(&self.env).map_err(|e| e.to_string())?;
        let (public, secret) = (self.var(&t.public_key_env), self.var(&t.secret_key_env));
        let keys = (!t.public_key_env.is_empty()).then_some((public, secret));
        let receiver = Receiver::new(&t.url, keys).map_err(|e| e.to_string())?;

        let journal = self.journal();
        let marks = read_journal(&journal, |r| r.run_marks())?;
        let file = CursorFile {
            path: self.state_dir().join("trace-sent.json"),
        };
        let mut at = file.load().map_err(|e| e.to_string())?;
        let pending = at.pending(&marks);
        let (project, repository) = (base_name(&self.root), self.repository());
        let from = Source {
            project: &project,
            repository: &repository,
            environment: &t.environment,
            exporter: VERSION,
        };
        let mut sent = 0;
        let mut send = |id: i64| -> Result<(), String> {
            let run = read_journal(&journal, |r| r.traced_run(id))?;
            let run = run.ok_or("저널에서 없어졌습니다")?;
            let body = request(&run, &from, &self.masker);
            receiver.send(cx, &body).map_err(|e| e.to_string())?;
            at = at.after(id, &pending, &marks);
            file.save(&at).map_err(|e| e.to_string())?;
            sent += 1;
            Ok(())
        };
        let ended = pending.iter().try_for_each(|id| {
            send(*id)
                .map_err(|e| format!("실행 {id}을 보내지 못했습니다 (다음에 이어 보냅니다): {e}"))
        });
        let left = pending.len() - sent;
        let line = format!("보냄\t{sent}\t남음\t{left}");
        print(out, &line, &self.masker)?;
        Ok(ended?)
    }

    /// 대상 레포의 `소유자/이름`이다. GitHub를 쓰지 않으면 빈 값이다. `repo.url`은 이 컴퓨터의 경로일 수 있어 보지 않는다.
    fn repository(&self) -> String {
        let t = &self.config.tracker;
        if t.owner.is_empty() || t.repo.is_empty() {
            return String::new();
        }
        format!("{}/{}", t.owner, t.repo)
    }
}

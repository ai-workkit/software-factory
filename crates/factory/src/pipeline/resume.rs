//! 닫히지 않은 실행을 이어 간다.

use ::journal::{step, OpenRun};

use super::poll::{Agents, Results};
use super::publish::NOTE_OPENED;
use super::run::{Begin, NOTE_MISMATCH};
use super::{journal, Deps, Halt, RunError, RunResult, HEAD_FAILED, HEAD_SKIPPED, NOTICE_TAIL};
use crate::core::{Cause, Outcome, Status, Task};
use crate::io::workspace::branch_for;
use crate::judge::outgoing::Masked;
use crate::judge::spec::visible;
use crate::roles::Cancel;

impl Deps {
    /// 브랜치를 올린 실행은 남은 단계만 하고, 올리기 전에 멈춘 실행은 닫은 뒤 일감이 아직 진행 중이면 처음부터 다시 한다.
    /// 한 실행이 실패해도 나머지는 계속한다.
    pub(super) fn resume(&self, cx: &Cancel, results: &mut Results) -> Result<Agents, String> {
        for run in self.recorder.unfinished().map_err(journal)? {
            if Deps::signaled(cx) {
                break;
            }
            let task = match self.tracker.get(cx, &run.task_id) {
                Ok(task) => visible(&task),
                Err(e) => {
                    self.log
                        .line(&format!("{} 이어 가기 실패: {e}", run.task_id));
                    continue;
                }
            };
            let Some(ended) = self.resume_run(cx, &run, &task)? else {
                continue;
            };
            let failed = ended.as_ref().err().filter(|e| !e.limited);
            let failed = failed.map(|e| format!("이어 가기 실패: {e}"));
            let (result, limited) = self.told(&task.id, ended);
            if let Some(reason) = failed {
                self.notify_once(cx, &task, &reason);
            }
            results.insert(task.id.clone(), result);
            if limited {
                return Ok(Agents::Limited);
            }
        }
        Ok(Agents::Available)
    }

    /// 일감이 더는 진행 중이 아니거나 작성자 때문에 거절해 실행을 닫기만 했으면 `None`이다.
    fn resume_run(
        &self,
        cx: &Cancel,
        run: &OpenRun,
        task: &Task,
    ) -> Result<Option<Result<RunResult, RunError>>, String> {
        let id = &task.id;
        let push = self.recorder.done(run.id, step::PUSH).map_err(journal)?;
        // 작성자를 허용 목록에서 뺐으면 올린 브랜치의 남은 단계도, 처음부터 다시 하는 것도 하지 않고 실행을 닫는다.
        // 닫아야 `poll`마다 다시 걸리지 않는다. 접수하지 않은 일감처럼 결과에 세지 않는다
        let goes_on = push.is_some() || task.status == Status::InProgress;
        if let Some(mut detail) = self.author_refusal(task).filter(|_| goes_on) {
            let attempts = push.as_ref().map_or(0, |push| push.attempt);
            if push.is_some() {
                let branch = branch_for(id);
                detail.push_str(&format!(
                    " 올려 둔 브랜치 {branch}은 그대로 두고 남은 단계를 하지 않았습니다."
                ));
            }
            let halt = Halt {
                outcome: Outcome::Skipped,
                cause: Some(Cause::Author),
                headline: HEAD_SKIPPED,
                detail,
            };
            self.halt(cx, task, Some(run.id), attempts, &halt, &[]);
            return Ok(None);
        }
        if let Some(push) = push {
            self.log.line(&format!("{id} 올린 뒤 단계부터 이어 감"));
            // 문서 불일치 줄은 저널의 에이전트 단계에서 다시 읽어 실행 기록에 남긴다
            let answered = self.recorder.done(run.id, step::AGENT).map_err(journal)?;
            let mismatch = answered.map(|step| step.detail).filter(|d| !d.is_empty());
            let notes = mismatch.map(|text| self.note(NOTE_MISMATCH, &text));
            let (body, notes) = (self.mask(&push.detail), notes.into_iter().collect());
            // 겹치는 변경은 올릴 때 본 것이 본문에 있다. 다시 보지 않는다
            let (attempts, seen) = (push.attempt, Masked::default());
            let ended = self.after_push(cx, task, run.id, attempts, body, NOTE_OPENED, notes, seen);
            return Ok(Some(ended));
        }
        let none = Masked::default();
        let closed = (self.recorder).finish(run.id, Outcome::Interrupted, None, 0, &none, &none);
        closed.map_err(journal)?;
        if task.status != Status::InProgress {
            return Ok(None);
        }
        self.log.line(&format!("{id} 처음부터 다시 함"));
        Ok(Some(self.start(cx, task, Begin::Again)))
    }

    /// 주기마다 되풀이될 수 있는 사유를 일감마다 한 번만 알린다.
    fn notify_once(&self, cx: &Cancel, task: &Task, reason: &str) {
        if self.first_time(&task.id, &self.mask(reason)) {
            // 자르는 자리가 비밀값의 중간일 수 있어 `tail`이 먼저 가린다
            let tail = self.masker.tail(reason, NOTICE_TAIL);
            let (id, title) = (&task.id, &task.title);
            self.notify(
                cx,
                &format!("[{HEAD_FAILED}] {id} {title}\n{}", tail.as_str()),
            );
        }
    }

    /// 실행의 결과와 한도에 걸렸는지다. 한도가 아닌 오류는 진행 로그에 남긴다.
    pub(super) fn told(&self, id: &str, ended: Result<RunResult, RunError>) -> (RunResult, bool) {
        match ended {
            Ok(result) => (result, false),
            Err(e) => {
                if !e.limited {
                    self.log.line(&format!("{id} 실패: {e}"));
                }
                (e.result, e.limited)
            }
        }
    }
}

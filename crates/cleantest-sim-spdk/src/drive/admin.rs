//! What the drive does for its admin queue, and a controller's reset.

use cleantest_sim::device::{Outbox, ProcessId};

use super::{Admin, AdminFault, Answer, NvmeDrive, QueueKey, Reset, Status, Step, Work, stop};

impl NvmeDrive {
    /// Takes an admin command; its answer waits for [`NvmeDrive::take_admin`].
    pub(crate) fn submit_admin(&mut self, cid: u16, admin: Admin, out: &mut Outbox<'_, Self>) {
        let fault = out.reach::<AdminFault>();
        if self.gone || fault == Some(AdminFault::Lose) {
            return;
        }
        let refused = match fault {
            Some(AdminFault::Fail(status)) => Some(status),
            _ => None,
        };
        let owner = out.caller();
        let id = out.in_order(("admin", 0), self.latency, Work(Step::Admin { owner, cid, admin, refused }));
        self.admin.entry(owner).or_default().working.entry(cid).or_default().push(id);
    }
    pub(super) fn run_admin(&mut self, owner: Option<ProcessId>, cid: u16, (admin, refused): (Admin, Option<Status>), out: &mut Outbox<'_, Self>) {
        let status = refused.unwrap_or_else(|| self.perform_admin(admin, out));
        let queue = self.admin.entry(owner).or_default();
        queue.working.remove(&cid);
        queue.answers.push_back(Answer { cid, status, bytes: Vec::new() });
    }
    /// Takes the next answer of `owner`'s admin queue.
    pub(crate) fn take_admin(&mut self, owner: Option<ProcessId>) -> Option<Answer> {
        self.admin.get_mut(&owner)?.answers.pop_front()
    }

    fn perform_admin(&mut self, admin: Admin, out: &mut Outbox<'_, Self>) -> Status {
        match admin {
            Admin::DeleteSubmission(key) => self.retire(key, out),
            Admin::DeleteCompletion(key) => match key.and_then(|key| Some((key, self.queues.get(&key)?.retired))) {
                None => Status::NO_SUCH_QUEUE,
                Some((_, false)) => Status::QUEUE_IN_USE,
                Some((key, true)) => {
                    self.queues.remove(&key);
                    Status::DONE
                }
            },
            Admin::Unknown => Status::INVALID_OPCODE,
        }
    }
    /// Ends every command of a submission queue, each done or aborted, before it says the queue
    /// is gone. The answers stay for whoever reads the completion queue.
    fn retire(&mut self, key: Option<QueueKey>, out: &mut Outbox<'_, Self>) -> Status {
        let Some(key) = key.filter(|key| self.queues.get(key).is_some_and(|queue| !queue.retired)) else {
            return Status::NO_SUCH_QUEUE;
        };
        let (cids, owner): (Vec<u16>, _) = (self.queues[&key].working.keys().copied().collect(), self.queues[&key].owner);
        let answers = self.delete_queue(key, out);
        let queue = self.queues.entry(key).or_default();
        (queue.retired, queue.owner) = (true, owner);
        queue.answers = answers;
        for cid in cids {
            if queue.answers.iter().all(|answer| answer.cid != cid) {
                queue.answers.push_back(Answer {
                    cid,
                    status: Status::QUEUE_GONE,
                    bytes: Vec::new(),
                });
            }
        }
        Status::DONE
    }

    /// Resets the controller: every queue of the calling process is gone, with what it held.
    /// Whether it came back: one that did not has touched nothing, and its commands go on.
    pub(crate) fn reset(&mut self, out: &mut Outbox<'_, Self>) -> bool {
        if self.gone || out.reach::<Reset>() == Some(Reset::Stuck) {
            return false;
        }
        self.drop_queues(out.caller(), out);
        true
    }
    /// Ends every queue of `owner`, the admin queue too, and answers nobody: a command is done or
    /// it is not.
    pub(crate) fn drop_queues(&mut self, owner: Option<ProcessId>, out: &mut Outbox<'_, Self>) {
        if let Some(mut admin) = self.admin.remove(&owner) {
            stop(&mut admin, out);
        }
        let keys: Vec<QueueKey> = self.queues.iter().filter(|(_, q)| q.owner == owner).map(|(key, _)| *key).collect();
        for key in keys {
            self.delete_queue(key, out);
        }
    }
}

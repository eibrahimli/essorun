//! Messages that wait in the queue of a session, and those that come back.

use super::{
    AppState, Change, Delivery, Draft, DraftKey, Key, MachineId, Operation, Tab,
    requests::{Call, save_first},
};
use crate::{
    daemon::{Failure, Result},
    memory::TakeBack,
};
use essorun_core::{
    api::{Problem, QueuedFile, QueuedMessage, Reply, Request, RunState, TakenBack},
    id::Id,
};
use gpui_kit::{AsyncApp, Context, Task, WeakEntity};

/// What the machine last said about one queue.
#[derive(Default)]
pub(super) struct Queue {
    version: Option<u64>,
    messages: Vec<QueuedMessage>,
    failure: Option<Failure>,
    reading: Option<Task<()>>,
}

/// A message above the box. `sure` is false when the machine did not confirm
/// that it came back.
pub struct QueueRow<'a> {
    pub message: &'a QueuedMessage,
    pub moving: bool,
    pub sure: bool,
}

impl AppState {
    /// The waiting messages, oldest first. One that perhaps came back already
    /// keeps its row until the machine says so.
    pub fn queue_rows(&self, key: &Key) -> Vec<QueueRow<'_>> {
        let listed = self
            .queues
            .get(key)
            .map_or(&[][..], |queue| &queue.messages);
        let missing = self.memory.take_backs.iter().filter(|one| {
            one.key == *key && one.edit && listed.iter().all(|other| other.id != one.message.id)
        });
        missing
            .map(|one| &one.message)
            .chain(listed)
            .map(|message| {
                let operation = Operation::TakeBack(key.clone(), message.id.clone());
                let moving = self.operation(&operation) == Some(&Delivery::Sending);
                QueueRow {
                    message,
                    moving,
                    sure: moving || self.asked_back(key, &message.id).is_none(),
                }
            })
            .collect()
    }

    pub fn queue_failure(&self, key: &Key) -> Option<&Failure> {
        self.queues.get(key)?.failure.as_ref()
    }

    /// Why a message did not come back, when its row cannot say it.
    pub fn take_back_failure(&self, key: &Key) -> Option<&Failure> {
        self.operations
            .iter()
            .find_map(|(operation, delivery)| match (operation, delivery) {
                (Operation::TakeBack(one, message), Delivery::NotSent(failure))
                    if one == key && self.asked_back(key, message).is_none() =>
                {
                    Some(failure)
                }
                _ => None,
            })
    }

    /// Whether Continue would only send the queue. It would also let an interrupted
    /// run go on, and that run could publish its work.
    pub fn can_continue_queue(&self, key: &Key) -> bool {
        let Some(info) = self.session(key).map(|row| &row.session.info) else {
            return false;
        };
        let Some(run) = &info.run else {
            return true;
        };
        self.machine(&key.machine)
            .and_then(|machine| {
                let job = machine.job_of(info)?;
                machine.run(&job.info.job.id, run)
            })
            .is_some_and(|(_, run)| run.state.is_over() && run.state != RunState::Interrupted)
    }

    /// Reads the queue again when the user asks for it.
    pub fn read_queue(&mut self, key: &Key, cx: &mut Context<Self>) {
        self.forget_queue_version(key);
        self.sync_queue(key, cx);
        cx.emit(Change::Session(key.clone()));
    }

    /// The next news is read even when its version is not newer.
    pub(super) fn forget_queue_version(&mut self, key: &Key) {
        if let Some(queue) = self.queues.get_mut(key) {
            queue.version = None;
            queue.reading = None;
        }
    }

    /// Reads the queue of an open conversation when the machine has a newer one.
    pub(super) fn sync_queue(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(newest) = self.session(key).map(|row| row.session.info.queue) else {
            return;
        };
        if newest.waiting == 0 {
            self.queues.remove(key);
            self.forget_removed(key);
            return;
        }
        if !self.histories.contains_key(key) {
            self.queues.remove(key);
            return;
        }
        let queue = self.queues.entry(key.clone()).or_default();
        if queue.reading.is_some() || queue.version.is_some_and(|known| known >= newest.version) {
            return;
        }
        queue.failure = None;
        let key = key.clone();
        queue.reading = Some(cx.spawn(async move |entity, cx| {
            let result = read(&entity, &key, cx).await;
            let _ = entity.update(cx, |state, cx| state.queue_read(&key, result, cx));
        }));
    }

    fn queue_read(
        &mut self,
        key: &Key,
        result: Result<(u64, Vec<QueuedMessage>)>,
        cx: &mut Context<Self>,
    ) {
        let newest = self
            .session(key)
            .map_or(0, |row| row.session.info.queue.version);
        let Some(queue) = self.queues.get_mut(key) else {
            return;
        };
        queue.reading = None;
        match result {
            Ok((version, _)) if version < newest => self.sync_queue(key, cx),
            Ok((version, messages)) => {
                queue.version = Some(version);
                queue.messages = messages;
                self.forget_removed(key);
            }
            Err(failure) => queue.failure = Some(failure),
        }
        cx.emit(Change::Session(key.clone()));
    }

    /// A message that is no longer listed needs no second try to remove it.
    fn forget_removed(&mut self, key: &Key) {
        let listed = self
            .queues
            .get(key)
            .map_or(&[][..], |queue| &queue.messages);
        let before = self.memory.take_backs.len();
        self.memory.take_backs.retain(|one| {
            one.key != *key || one.edit || listed.iter().any(|other| other.id == one.message.id)
        });
        if before != self.memory.take_backs.len() {
            self.save();
        }
    }

    fn asked_back(&self, key: &Key, message: &Id) -> Option<&TakeBack> {
        let mut all = self.memory.take_backs.iter();
        all.find(|one| one.key == *key && one.message.id == *message)
    }

    /// Sessions with a message that may already be out of the queue.
    pub(super) fn unconfirmed_edits(&self) -> impl Iterator<Item = &Key> {
        self.memory.take_backs.iter().filter_map(|one| {
            let operation = Operation::TakeBack(one.key.clone(), one.message.id.clone());
            (one.edit && self.operation(&operation) != Some(&Delivery::Sending)).then_some(&one.key)
        })
    }

    /// Whether a message is on its way into the message box.
    pub fn edits_waiting(&self, key: &Key) -> bool {
        self.memory.take_backs.iter().any(|one| {
            let operation = Operation::TakeBack(key.clone(), one.message.id.clone());
            one.key == *key && one.edit && self.operation(&operation) == Some(&Delivery::Sending)
        })
    }

    /// The text of the box belongs to a send until the machine has answered.
    fn box_is_held(&self, key: &Key) -> bool {
        let draft = DraftKey::Session(key.clone());
        self.delivery(&draft) == Some(&Delivery::Sending) || self.unconfirmed(&draft).is_some()
    }

    /// Whether the first try was to edit the message.
    pub fn takes_for_edit(&self, key: &Key, message: &Id) -> bool {
        self.asked_back(key, message).is_some_and(|one| one.edit)
    }

    /// Takes a message out of the queue, into the message box or for good. A
    /// second try has the same id, so the daemon repeats its first answer.
    pub fn take_back(&mut self, key: Key, message: &Id, edit: bool, cx: &mut Context<Self>) {
        let operation = Operation::TakeBack(key.clone(), message.clone());
        if self.operation(&operation) == Some(&Delivery::Sending) || edit && self.box_is_held(&key)
        {
            return;
        }
        self.forget_take_back_failures(&key);
        let known = self.asked_back(&key, message).cloned();
        let again = known.is_some();
        let request = match known {
            Some(known) => TakeBack { edit, ..known },
            None => {
                let listed = self
                    .queues
                    .get(&key)
                    .map_or(&[][..], |queue| &queue.messages);
                let Some(message) = listed.iter().find(|one| one.id == *message) else {
                    return;
                };
                TakeBack {
                    id: Id::random(),
                    key,
                    message: message.clone(),
                    edit,
                }
            }
        };
        self.send_take_back(request, again, cx);
    }

    /// Goes on with the messages that were on their way into the box when the
    /// answer got lost.
    pub(super) fn repeat_edits(&mut self, which: impl Fn(&Key) -> bool, cx: &mut Context<Self>) {
        let lost: Vec<_> = self
            .memory
            .take_backs
            .iter()
            .filter(|one| {
                let operation = Operation::TakeBack(one.key.clone(), one.message.id.clone());
                one.edit
                    && which(&one.key)
                    && !self.box_is_held(&one.key)
                    && self.operation(&operation) != Some(&Delivery::Sending)
            })
            .cloned()
            .collect();
        for request in lost {
            self.send_take_back(request, true, cx);
        }
    }

    fn send_take_back(&mut self, request: TakeBack, again: bool, cx: &mut Context<Self>) {
        let (key, message) = (request.key.clone(), request.message.id.clone());
        let take_backs = &mut self.memory.take_backs;
        match take_backs.iter_mut().find(|one| one.id == request.id) {
            Some(one) => *one = request.clone(),
            None => take_backs.push(request.clone()),
        }
        let write = self.write_memory();
        self.set_operation(
            Operation::TakeBack(key.clone(), message.clone()),
            Delivery::Sending,
            cx,
        );
        cx.spawn(async move |entity, cx| {
            save_first(&entity, write, cx).await;
            let call = Call::Core(Request::TakeBack {
                id: request.id.clone(),
                session: key.id.clone(),
                message,
            });
            let Ok(task) = entity.update(cx, |state, cx| state.call(&key.machine, call, cx)) else {
                return;
            };
            let result = task.await.and_then(|reply| match reply {
                Reply::TakenBack(taken)
                    if taken.id == request.id
                        && taken.session == key.id
                        && taken.message == request.message.id =>
                {
                    Ok(taken)
                }
                _ => Err(Failure::UnexpectedReply),
            });
            let _ = entity.update(cx, |state, cx| {
                state.took_back(&request.id, again, result, cx)
            });
        })
        .detach();
    }

    fn took_back(
        &mut self,
        request: &Id,
        again: bool,
        result: Result<TakenBack>,
        cx: &mut Context<Self>,
    ) {
        let take_backs = &mut self.memory.take_backs;
        let Some(index) = take_backs.iter().position(|one| one.id == *request) else {
            return;
        };
        let TakeBack {
            key, message, edit, ..
        } = take_backs[index].clone();
        let operation = Operation::TakeBack(key.clone(), message.id.clone());
        let (settled, back, failure) = match result {
            Ok(taken) => (true, Some((taken.text, taken.files)), None),
            // The message is not with the agent. An earlier try may have taken it,
            // and the daemon forgets its answer after a day.
            Err(Failure::Refused(Problem::MessageGone)) if again && edit => (
                true,
                Some((message.text.clone(), message.files.clone())),
                None,
            ),
            Err(failure) => {
                let gone = matches!(
                    failure,
                    Failure::Refused(Problem::MessageGone | Problem::MessageSending)
                );
                let refused = matches!(failure, Failure::Offline | Failure::Refused(_));
                (gone || refused && !again, None, Some(failure))
            }
        };
        if settled {
            self.memory.take_backs.remove(index);
        }
        let left = match &failure {
            None => true,
            Some(Failure::Refused(Problem::MessageGone | Problem::MessageSending)) => true,
            Some(_) => false,
        };
        if left {
            if let Some(queue) = self.queues.get_mut(&key) {
                queue.messages.retain(|one| one.id != message.id);
            }
            self.forget_queue_version(&key);
        }
        if let Some((text, files)) = back.filter(|_| edit) {
            self.put_back(&key, text, files);
        }
        self.save();
        match failure {
            Some(failure) => self.set_operation(operation, Delivery::NotSent(failure), cx),
            None => {
                self.operations.remove(&operation);
            }
        }
        if left {
            self.sync_queue(&key, cx);
        }
        cx.emit(Change::Draft(DraftKey::Session(key.clone())));
        cx.emit(Change::Session(key));
    }

    /// The message that came back stands before the text that was there already.
    fn put_back(&mut self, key: &Key, text: String, mut files: Vec<QueuedFile>) {
        let draft = DraftKey::Session(key.clone());
        let old = self.memory.draft(&draft);
        let text = match old.map_or("", |old| &old.text) {
            "" => text,
            old if text.is_empty() => old.to_owned(),
            old => format!("{text}\n\n{old}"),
        };
        files.extend(old.into_iter().flat_map(|old| old.files.iter().cloned()));
        let is_open = self.tabs().location(&Tab::Session(key.clone())).is_some();
        let not_sent = old.is_some_and(|old| old.not_sent) || !is_open;
        self.memory.put_draft(Draft {
            key: draft,
            text,
            attempt: None,
            not_sent,
            files,
            queue: false,
        });
    }

    /// The user goes on, so what was said about the last message is old.
    pub(super) fn forget_take_back_failures(&mut self, key: &Key) {
        let keep: Vec<_> = (self.memory.take_backs.iter())
            .map(|one| Operation::TakeBack(one.key.clone(), one.message.id.clone()))
            .collect();
        self.operations.retain(|operation, delivery| {
            !matches!(operation, Operation::TakeBack(one, _) if one == key)
                || *delivery == Delivery::Sending
                || keep.contains(operation)
        });
    }

    /// A deleted session has no queue. A message that was on its way into the box
    /// becomes a draft of the session, which is then saved like the others.
    pub(super) fn forget_queues(&mut self, gone: impl Fn(&Key) -> bool) {
        self.queues.retain(|key, _| !gone(key));
        self.operations
            .retain(|operation, _| !matches!(operation, Operation::TakeBack(key, _) if gone(key)));
        let lost: Vec<_> = self
            .memory
            .take_backs
            .extract_if(.., |one| gone(&one.key))
            .filter(|one| one.edit)
            .collect();
        for one in lost {
            self.put_back(&one.key, one.message.text, Vec::new());
        }
    }

    /// Reads all queues of a machine again after a new connection.
    pub(super) fn sync_queues(&mut self, machine: &MachineId, cx: &mut Context<Self>) {
        let open: Vec<_> = self
            .histories
            .keys()
            .filter(|key| key.machine == *machine)
            .cloned()
            .collect();
        for key in open {
            self.forget_queue_version(&key);
            self.sync_queue(&key, cx);
        }
    }

    pub fn has_draft(&self, key: &DraftKey) -> bool {
        self.memory.draft(key).is_some()
    }

    /// Files of the message in the box. They are on the machine already.
    pub fn draft_files(&self, key: &DraftKey) -> &[QueuedFile] {
        self.memory.draft(key).map_or(&[], |draft| &draft.files)
    }

    pub fn remove_draft_file(&mut self, key: &DraftKey, file: &Id, cx: &mut Context<Self>) {
        if self.unconfirmed(key).is_some() || self.delivery(key) == Some(&Delivery::Sending) {
            return;
        }
        if let Some(mut draft) = self.memory.draft(key).cloned() {
            draft.files.retain(|one| one.id != *file);
            self.memory.put_draft(draft);
            self.save();
            cx.emit(Change::Draft(key.clone()));
        }
    }
}

/// Reads all pages. The pages of two versions do not fit together.
async fn read(
    entity: &WeakEntity<AppState>,
    key: &Key,
    cx: &mut AsyncApp,
) -> Result<(u64, Vec<QueuedMessage>)> {
    let mut messages = Vec::new();
    let mut version = None;
    let mut after = None;
    loop {
        let call = Call::Core(Request::Queue {
            session: key.id.clone(),
            after: after.clone(),
        });
        let reply = entity
            .update(cx, |state, cx| state.call(&key.machine, call, cx))
            .map_err(|_| Failure::NoAnswer)?;
        let Reply::Queue(page) = reply.await? else {
            return Err(Failure::UnexpectedReply);
        };
        if page.session != key.id || page.next.is_some() && page.next == after {
            return Err(Failure::UnexpectedReply);
        }
        if after.is_some() && version != Some(page.version) {
            messages.clear();
            after = None;
            continue;
        }
        version = Some(page.version);
        messages.extend(page.messages);
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok((page.version, messages)),
        }
    }
}

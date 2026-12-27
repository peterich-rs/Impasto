//! [`crate::session::MethodExec`] backed by the process runtime and an optional main poster.

use std::sync::Arc;

use crate::session::{IoEvent, MethodExec, PluginResult, Settle, Work};

use crate::host::command::Command;
use crate::host::queue::Inbox;

use crate::host::TaskRunner;

pub struct RtExec {
    pub runtime: tokio::runtime::Handle,
    pub io: Arc<dyn TaskRunner>,
    pub main: Option<Arc<dyn TaskRunner>>,
}

impl MethodExec for RtExec {
    fn spawn(&self, task: crate::session::HostFuture) {
        drop(self.runtime.spawn(task));
    }

    fn worker(&self, settle: Settle, work: Work) {
        self.io.post(Box::new(move || settle.send(work())));
    }

    fn main_thread(&self, settle: Settle, work: Work) {
        match &self.main {
            Some(main) if main.runs_on_current_thread() => settle.send(work()),
            Some(main) => {
                main.post(Box::new(move || settle.send(work())));
            }
            None => settle.send(PluginResult::Failed {
                message: "module needs a main-thread host".into(),
            }),
        }
    }

    fn now(&self, settle: Settle, result: PluginResult) {
        settle.send(result);
    }
}

pub fn settle_factory(inbox: Arc<Inbox>) -> Arc<dyn Fn(u64) -> Settle + Send + Sync> {
    Arc::new(move |token| {
        let inbox = Arc::clone(&inbox);
        Settle::new(move |result| {
            inbox.post(Command::Io(IoEvent::Plugin { token, result }));
        })
    })
}

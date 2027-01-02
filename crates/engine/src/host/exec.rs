//! [`crate::session::MethodExec`] backed by the process runtime and an optional main runner.

use std::sync::Arc;

use crate::session::{MethodExec, PluginResult, Settle, Work};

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
                let payload = Arc::new(std::sync::Mutex::new(Some((settle, work))));
                let task_payload = Arc::clone(&payload);
                if !main.post(Box::new(move || {
                    if let Some((settle, work)) = task_payload
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take()
                    {
                        settle.send(work());
                    }
                })) && let Some((settle, _)) = payload
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                {
                    settle.send(PluginResult::Failed {
                        message: "module needs an attached main-thread host".into(),
                    });
                }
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

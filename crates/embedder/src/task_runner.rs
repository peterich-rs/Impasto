//! Named queues for thread-affine host work and owned cross-thread messages.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

pub type Task = Box<dyn FnOnce() + Send + 'static>;
pub type CancelHook = Box<dyn FnOnce() + Send + 'static>;
pub type MainThreadPoster = Arc<dyn Fn(Task) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TaskQueueId(u64);

impl Default for TaskQueueId {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskQueueId {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

struct TaskHandleInner {
    done: AtomicBool,
    on_cancel: Mutex<Option<CancelHook>>,
}

#[derive(Clone)]
pub struct TaskHandle(Arc<TaskHandleInner>);

impl Default for TaskHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskHandle {
    pub fn new() -> Self {
        Self(Arc::new(TaskHandleInner {
            done: AtomicBool::new(false),
            on_cancel: Mutex::new(None),
        }))
    }

    #[doc(hidden)]
    pub fn is_pending(&self) -> bool {
        !self.0.done.load(Ordering::Acquire)
    }

    #[doc(hidden)]
    pub fn set_cancel(&self, on_cancel: impl FnOnce() + Send + 'static) {
        let immediate = {
            let mut slot = runner_lock(&self.0.on_cancel);
            if self.0.done.load(Ordering::Acquire) {
                Some(Box::new(on_cancel) as CancelHook)
            } else {
                *slot = Some(Box::new(on_cancel));
                None
            }
        };
        if let Some(hook) = immediate {
            hook();
        }
    }

    pub fn cancel(&self) {
        let hook = {
            let mut slot = runner_lock(&self.0.on_cancel);
            if self.0.done.swap(true, Ordering::AcqRel) {
                None
            } else {
                slot.take()
            }
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    pub fn run(&self, task: Task) {
        let dropped_hook = {
            let mut slot = runner_lock(&self.0.on_cancel);
            if self.0.done.swap(true, Ordering::AcqRel) {
                return;
            }
            slot.take()
        };
        drop(dropped_hook);
        task();
    }
}

pub trait TaskRunner: Send + Sync + 'static {
    /// Enqueues work for a later turn and never invokes it inline.
    /// Returns false when the queue has shut down.
    fn post(&self, task: Task) -> bool;
    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle;
    fn runs_on_current_thread(&self) -> bool;
    fn queue_id(&self) -> TaskQueueId;

    fn monotonic_ms(&self) -> f64 {
        crate::vsync::mono_ms()
    }
}

#[derive(Clone)]
pub struct TaskRunners {
    pub platform: Arc<dyn TaskRunner>,
    pub ui: Arc<dyn TaskRunner>,
    pub raster: Arc<dyn TaskRunner>,
    pub io: Arc<dyn TaskRunner>,
}

type Delayed = (TaskHandle, Task);

#[derive(Default)]
struct Tasks {
    ready: VecDeque<Task>,
    delayed: BTreeMap<(Duration, u64), Delayed>,
    next: u64,
    closed: bool,
}

impl Tasks {
    fn schedule(
        &mut self,
        when: Duration,
        handle: TaskHandle,
        task: Task,
    ) -> Option<(Duration, u64)> {
        if !self.closed {
            self.next = self.next.wrapping_add(1);
            let key = (when, self.next);
            self.delayed.insert(key, (handle, task));
            Some(key)
        } else {
            None
        }
    }

    fn take(&mut self, now: Duration) -> Option<Task> {
        if self
            .delayed
            .first_key_value()
            .is_some_and(|(&(when, _), (handle, _))| !handle.is_pending() || when <= now)
        {
            let (_, (handle, task)) = self.delayed.pop_first()?;
            return Some(Box::new(move || handle.run(task)));
        }
        self.ready.pop_front()
    }
}

#[derive(Default)]
struct ThreadQueue {
    tasks: Mutex<Tasks>,
    changed: Condvar,
}

pub use crate::plugin::thread::ThreadRole;

pub struct ThreadTaskRunner {
    id: TaskQueueId,
    owner: ThreadId,
    epoch: Instant,
    queue: Arc<ThreadQueue>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ThreadTaskRunner {
    pub fn start(name: &str) -> std::io::Result<Arc<Self>> {
        Self::start_with_role(name, ThreadRole::Background)
    }

    #[doc(hidden)]
    pub fn start_with_role(name: &str, role: ThreadRole) -> std::io::Result<Arc<Self>> {
        let epoch = Instant::now();
        let queue = Arc::new(ThreadQueue::default());
        let pending = Arc::clone(&queue);
        let worker = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                role.apply();
                while let Some(task) = take_thread_task(&pending, epoch) {
                    // A task reports failures through its own reply channel. Keep
                    // the queue alive so it can still retire thread-local resources.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
                }
            })?;
        Ok(Arc::new(Self {
            id: TaskQueueId::new(),
            owner: worker.thread().id(),
            epoch,
            queue,
            worker: Mutex::new(Some(worker)),
        }))
    }
}

fn take_thread_task(queue: &ThreadQueue, epoch: Instant) -> Option<Task> {
    let mut tasks = queue
        .tasks
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    loop {
        let now = epoch.elapsed();
        if let Some(task) = tasks.take(now) {
            return Some(task);
        }
        if tasks.closed {
            return None;
        }
        tasks = match tasks.delayed.first_key_value() {
            Some((&(when, _), _)) => {
                queue
                    .changed
                    .wait_timeout(tasks, when.saturating_sub(now))
                    .unwrap_or_else(|error| error.into_inner())
                    .0
            }
            None => queue
                .changed
                .wait(tasks)
                .unwrap_or_else(|error| error.into_inner()),
        };
    }
}

impl TaskRunner for ThreadTaskRunner {
    fn post(&self, task: Task) -> bool {
        let mut tasks = self
            .queue
            .tasks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if tasks.closed {
            return false;
        }
        tasks.ready.push_back(task);
        self.queue.changed.notify_one();
        true
    }

    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle {
        let handle = TaskHandle::new();
        let key = {
            let mut tasks = runner_lock(&self.queue.tasks);
            if tasks.closed {
                handle.cancel();
                return handle;
            }
            let key = tasks.schedule(
                self.epoch.elapsed().saturating_add(delay),
                handle.clone(),
                task,
            );
            self.queue.changed.notify_one();
            key
        };
        if let Some(key) = key {
            let queue = Arc::downgrade(&self.queue);
            handle.set_cancel(move || {
                if let Some(queue) = queue.upgrade() {
                    let removed = {
                        let mut tasks = runner_lock(&queue.tasks);
                        let was_earliest = tasks
                            .delayed
                            .first_key_value()
                            .is_some_and(|(k, _)| *k == key);
                        let removed = tasks.delayed.remove(&key);
                        if removed.is_some() && was_earliest {
                            queue.changed.notify_one();
                        }
                        removed
                    };
                    drop(removed);
                }
            });
        }
        handle
    }

    fn runs_on_current_thread(&self) -> bool {
        self.owner == thread::current().id()
    }

    fn queue_id(&self) -> TaskQueueId {
        self.id
    }
}

impl ThreadTaskRunner {
    #[doc(hidden)]
    pub fn shutdown_and_join(&self) -> thread::Result<()> {
        self.close();
        if self.runs_on_current_thread() {
            return Ok(());
        }
        let worker = runner_lock(&self.worker).take();
        worker.map_or(Ok(()), JoinHandle::join)
    }

    #[doc(hidden)]
    pub fn close(&self) {
        let delayed = {
            let mut tasks = runner_lock(&self.queue.tasks);
            tasks.closed = true;
            std::mem::take(&mut tasks.delayed)
        };
        self.queue.changed.notify_one();
        drop(delayed);
    }
}

impl Drop for ThreadTaskRunner {
    fn drop(&mut self) {
        self.close();
    }
}

/// Adapts a native main loop for immediate work and delayed tasks.
pub struct PlatformTaskRunner {
    id: TaskQueueId,
    poster: MainThreadPoster,
    is_current: fn() -> bool,
    delay: Box<dyn Fn(Duration, Task) -> Option<CancelHook> + Send + Sync>,
}

impl PlatformTaskRunner {
    pub fn new(
        poster: MainThreadPoster,
        schedule_after: impl Fn(Duration, Task) + Send + Sync + 'static,
        is_current: fn() -> bool,
    ) -> Arc<Self> {
        Self::new_cancellable(
            poster,
            move |delay, task| {
                schedule_after(delay, task);
                None
            },
            is_current,
        )
    }

    pub fn new_cancellable(
        poster: MainThreadPoster,
        schedule_after: impl Fn(Duration, Task) -> Option<CancelHook> + Send + Sync + 'static,
        is_current: fn() -> bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            id: TaskQueueId::new(),
            poster,
            is_current,
            delay: Box::new(schedule_after),
        })
    }
}

impl TaskRunner for PlatformTaskRunner {
    fn post(&self, task: Task) -> bool {
        (self.poster)(task);
        true
    }

    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle {
        let handle = TaskHandle::new();
        let timer = handle.clone();
        if let Some(cancel) = (self.delay)(delay, Box::new(move || timer.run(task))) {
            handle.set_cancel(cancel);
        }
        handle
    }

    fn runs_on_current_thread(&self) -> bool {
        (self.is_current)()
    }

    fn queue_id(&self) -> TaskQueueId {
        self.id
    }
}

#[doc(hidden)]
pub struct WorkerTaskRunner {
    id: TaskQueueId,
    rt: tokio::runtime::Handle,
}

thread_local! {
    static WORKER: Cell<Option<TaskQueueId>> = const { Cell::new(None) };
    static BOUND_STATES: RefCell<HashMap<TaskQueueId, Box<dyn Any>>> = RefCell::default();
}

impl WorkerTaskRunner {
    #[doc(hidden)]
    pub fn new(rt: tokio::runtime::Handle) -> Self {
        Self {
            id: TaskQueueId::new(),
            rt,
        }
    }
}

impl TaskRunner for WorkerTaskRunner {
    fn post(&self, task: Task) -> bool {
        let id = self.id;
        self.rt.spawn_blocking(move || {
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    WORKER.set(None);
                }
            }
            WORKER.set(Some(id));
            let _reset = Reset;
            task();
        });
        true
    }

    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle {
        let handle = TaskHandle::new();
        let timer = handle.clone();
        let runner = Self {
            id: self.id,
            rt: self.rt.clone(),
        };
        let deadline = tokio::time::Instant::now() + delay;
        let join = self.rt.spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if timer.is_pending() {
                runner.post(Box::new(move || timer.run(task)));
            }
        });
        let abort = join.abort_handle();
        handle.set_cancel(move || abort.abort());
        handle
    }

    fn runs_on_current_thread(&self) -> bool {
        WORKER.get() == Some(self.id)
    }

    fn queue_id(&self) -> TaskQueueId {
        self.id
    }
}

/// A deterministic single-thread event loop. Producers may post from any
/// thread, and only the creator can advance its clock or run tasks.
pub struct ManualTaskRunner {
    id: TaskQueueId,
    owner: ThreadId,
    state: Arc<Mutex<(Duration, Tasks)>>,
}

impl Default for ManualTaskRunner {
    fn default() -> Self {
        Self {
            id: TaskQueueId::new(),
            owner: thread::current().id(),
            state: Arc::default(),
        }
    }
}

impl ManualTaskRunner {
    pub fn advance(&self, delta: Duration) {
        assert!(self.runs_on_current_thread());
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.0 = state.0.saturating_add(delta);
    }

    pub fn run_next(&self) -> bool {
        assert!(self.runs_on_current_thread());
        let next = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let now = state.0;
            state.1.take(now)
        };
        if let Some(task) = next {
            task();
            true
        } else {
            false
        }
    }
}

impl TaskRunner for ManualTaskRunner {
    fn post(&self, task: Task) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .1
            .ready
            .push_back(task);
        true
    }

    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle {
        let handle = TaskHandle::new();
        let key = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let when = state.0.saturating_add(delay);
            state.1.schedule(when, handle.clone(), task)
        };
        if let Some(key) = key {
            let state = Arc::downgrade(&self.state);
            handle.set_cancel(move || {
                if let Some(state) = state.upgrade() {
                    let removed = state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .1
                        .delayed
                        .remove(&key);
                    drop(removed);
                }
            });
        }
        handle
    }

    fn runs_on_current_thread(&self) -> bool {
        self.owner == thread::current().id()
    }

    fn queue_id(&self) -> TaskQueueId {
        self.id
    }

    fn monotonic_ms(&self) -> f64 {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .0
            .as_secs_f64()
            * 1000.0
    }
}

/// A serial queue with a stable identity during a one-way executor handoff.
pub struct SwitchableTaskRunner {
    id: TaskQueueId,
    state: Arc<Mutex<SwitchState>>,
}

struct SwitchState {
    target: Option<Arc<dyn TaskRunner>>,
    generation: u64,
    ready: VecDeque<Task>,
    delayed: BTreeMap<u64, (Instant, TaskHandle, Task, Option<TaskHandle>)>,
    next: u64,
}

impl SwitchableTaskRunner {
    pub fn new(target: Arc<dyn TaskRunner>) -> Self {
        Self {
            id: TaskQueueId::new(),
            state: Arc::new(Mutex::new(SwitchState {
                target: Some(target),
                generation: 0,
                ready: VecDeque::new(),
                delayed: BTreeMap::new(),
                next: 0,
            })),
        }
    }

    /// Pauses dispatch at the current task boundary on the source queue.
    #[doc(hidden)]
    pub fn begin_migration(&self) -> Option<Arc<dyn TaskRunner>> {
        let mut state = runner_lock(&self.state);
        let target = state.target.as_ref()?;
        assert!(
            target.runs_on_current_thread(),
            "handoff must begin on its source queue"
        );
        state.generation = state.generation.wrapping_add(1);
        state.target.take()
    }

    /// Aborts an in-flight migration during shutdown, discarding queued work and restoring a fallback target.
    #[doc(hidden)]
    pub fn abort_migration(&self, fallback: Arc<dyn TaskRunner>) {
        let (ready, delayed) = {
            let mut state = runner_lock(&self.state);
            if state.target.is_some() {
                return;
            }
            state.generation = state.generation.wrapping_add(1);
            let ready = std::mem::take(&mut state.ready);
            let delayed = std::mem::take(&mut state.delayed);
            state.target = Some(fallback);
            (ready, delayed)
        };
        for (_, (_, _, _, inner)) in delayed {
            if let Some(inner) = inner {
                inner.cancel();
            }
        }
        drop(ready);
    }

    /// Resumes dispatch on the destination after its thread-local state is installed.
    #[doc(hidden)]
    pub fn complete_migration(&self, target: Arc<dyn TaskRunner>) {
        assert!(
            target.runs_on_current_thread(),
            "handoff must complete on its destination queue"
        );
        let mut state = runner_lock(&self.state);
        assert!(state.target.is_none(), "handoff is already complete");
        let generation = state.generation;
        let pending = state.ready.len();
        for _ in 0..pending {
            if !self.post_ready(target.as_ref(), generation) {
                state.ready.clear();
                break;
            }
        }
        state.delayed.retain(|id, (when, handle, _, inner)| {
            if let Some(old) = inner.take() {
                old.cancel();
            }
            if !handle.is_pending() {
                return false;
            }
            *inner = Some(self.post_timer(target.as_ref(), generation, *id, *when));
            true
        });
        state.target = Some(target);
    }

    /// Returns true when the runner has an active destination on the current
    /// thread and no buffered ready tasks are waiting ahead of an inline turn.
    #[doc(hidden)]
    pub fn can_run_inline(&self) -> bool {
        let state = runner_lock(&self.state);
        state.ready.is_empty()
            && state
                .target
                .as_ref()
                .is_some_and(|target| target.runs_on_current_thread())
    }

    fn post_ready(&self, target: &dyn TaskRunner, generation: u64) -> bool {
        let state = Arc::downgrade(&self.state);
        target.post(Box::new(move || {
            let Some(state) = state.upgrade() else { return };
            let task = {
                let mut state = runner_lock(&state);
                if generation != state.generation {
                    return;
                }
                state.ready.pop_front()
            };
            if let Some(task) = task {
                task();
            }
        }))
    }

    fn post_timer(
        &self,
        target: &dyn TaskRunner,
        generation: u64,
        id: u64,
        when: Instant,
    ) -> TaskHandle {
        let state = Arc::downgrade(&self.state);
        target.post_delayed(
            when.saturating_duration_since(Instant::now()),
            Box::new(move || {
                let Some(state) = state.upgrade() else { return };
                let delayed = {
                    let mut state = runner_lock(&state);
                    if generation != state.generation {
                        return;
                    }
                    state.delayed.remove(&id)
                };
                if let Some((_, handle, task, _)) = delayed {
                    handle.run(task);
                }
            }),
        )
    }
}

impl TaskRunner for SwitchableTaskRunner {
    fn post(&self, task: Task) -> bool {
        let mut state = runner_lock(&self.state);
        // TaskRunner::post queues work. The target cannot run this task inline
        // and any waiting callback observes the FIFO after the lock is released.
        if let Some(target) = &state.target
            && !self.post_ready(target.as_ref(), state.generation)
        {
            return false;
        }
        state.ready.push_back(task);
        true
    }

    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle {
        let handle = TaskHandle::new();
        let Some(when) = Instant::now().checked_add(delay) else {
            handle.cancel();
            return handle;
        };
        let id = {
            let mut state = runner_lock(&self.state);
            state
                .delayed
                .retain(|_, (_, handle, _, _)| handle.is_pending());
            let id = state.next;
            state.next = state.next.wrapping_add(1);
            let inner = state
                .target
                .as_ref()
                .map(|target| self.post_timer(target.as_ref(), state.generation, id, when));
            state
                .delayed
                .insert(id, (when, handle.clone(), task, inner));
            id
        };
        let state = Arc::downgrade(&self.state);
        handle.set_cancel(move || {
            if let Some(state) = state.upgrade() {
                let removed = runner_lock(&state).delayed.remove(&id);
                if let Some((_, _, _, Some(inner))) = removed {
                    inner.cancel();
                }
            }
        });
        handle
    }

    fn runs_on_current_thread(&self) -> bool {
        runner_lock(&self.state)
            .target
            .as_ref()
            .is_some_and(|target| target.runs_on_current_thread())
    }

    fn queue_id(&self) -> TaskQueueId {
        self.id
    }
}

fn runner_lock<T>(state: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

/// The queue carries only an identifier. The state and all its borrows stay
/// on the owner thread, including construction and destruction.
#[doc(hidden)]
pub struct ThreadBound<T: 'static> {
    runner: Arc<dyn TaskRunner>,
    id: TaskQueueId,
    state: PhantomData<fn() -> T>,
}

impl<T> ThreadBound<T> {
    #[doc(hidden)]
    pub fn new(runner: Arc<dyn TaskRunner>) -> Self {
        Self {
            runner,
            id: TaskQueueId::new(),
            state: PhantomData,
        }
    }

    #[doc(hidden)]
    pub fn runner(&self) -> &Arc<dyn TaskRunner> {
        &self.runner
    }

    #[doc(hidden)]
    pub fn clear(&self) {
        assert!(self.runner.runs_on_current_thread());
        let value = BOUND_STATES.with_borrow_mut(|slots| slots.remove(&self.id));
        drop(value);
    }

    #[doc(hidden)]
    pub fn install(&self, value: T) {
        self.install_migrated(self.runner.as_ref(), value);
    }

    /// Removes the uniquely owned value on its source queue.
    #[doc(hidden)]
    pub fn extract(&self, source: &dyn TaskRunner) -> Option<T> {
        assert!(
            source.runs_on_current_thread(),
            "thread-bound extraction must run on the source queue"
        );
        BOUND_STATES.with_borrow_mut(|slots| {
            let value = slots.get(&self.id)?.downcast_ref::<Rc<RefCell<T>>>()?;
            if Rc::strong_count(value) != 1 {
                return None;
            }
            let value = slots.remove(&self.id)?.downcast::<Rc<RefCell<T>>>().ok()?;
            Rc::try_unwrap(*value).ok().map(RefCell::into_inner)
        })
    }

    /// Installs a value on the destination before logical dispatch resumes.
    #[doc(hidden)]
    pub fn install_migrated(&self, target: &dyn TaskRunner, value: T) {
        assert!(
            target.runs_on_current_thread(),
            "thread-bound installation must run on the destination queue"
        );
        let previous = BOUND_STATES
            .with_borrow_mut(|slots| slots.insert(self.id, Box::new(Rc::new(RefCell::new(value)))));
        assert!(
            previous.is_none(),
            "thread-bound state was already installed"
        );
    }

    #[doc(hidden)]
    pub fn with<R>(&self, work: impl FnOnce(&mut T) -> R) -> Option<R> {
        assert!(self.runner.runs_on_current_thread());
        // Clone a thread-local reference and release the map borrow before
        // running work, so independent slots can be accessed inline.
        let state = BOUND_STATES.with_borrow(|slots| {
            slots
                .get(&self.id)?
                .downcast_ref::<Rc<RefCell<T>>>()
                .map(Rc::clone)
        })?;
        let mut state = state.try_borrow_mut().ok()?;
        Some(work(&mut state))
    }
}

impl<T> Drop for ThreadBound<T> {
    fn drop(&mut self) {
        let id = self.id;
        let remove = move || {
            let value = BOUND_STATES.try_with(|slots| slots.borrow_mut().remove(&id));
            drop(value);
        };
        if self.runner.runs_on_current_thread() {
            remove();
        } else {
            self.runner.post(Box::new(remove));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn manual_queue_orders_work_and_advances_only_on_request() {
        let runner = ManualTaskRunner::default();
        let (send, recv) = mpsc::channel();
        for event in ["first", "second"] {
            let send = send.clone();
            runner.post(Box::new(move || send.send(event).unwrap()));
        }
        let canceled = runner.post_delayed(
            Duration::from_millis(2),
            Box::new(|| {
                panic!("canceled task ran");
            }),
        );
        canceled.cancel();
        let task = runner.post_delayed(
            Duration::from_millis(10),
            Box::new(move || {
                send.send("later").unwrap();
            }),
        );

        while runner.run_next() {}
        assert_eq!(recv.try_iter().collect::<Vec<_>>(), ["first", "second"]);
        runner.advance(Duration::from_millis(9));
        assert!(!runner.run_next());
        runner.advance(Duration::from_millis(1));
        assert!(runner.run_next());
        assert!(!task.is_pending());
        assert_eq!(recv.try_recv().unwrap(), "later");
    }

    #[test]
    fn handoff_preserves_ready_work_and_timer_handles() {
        let source = ThreadTaskRunner::start("test-ui-boot").unwrap();
        let platform = Arc::new(ManualTaskRunner::default());
        let queue = Arc::new(SwitchableTaskRunner::new(source));
        let slot = Arc::new(ThreadBound::new(Arc::clone(&queue) as Arc<dyn TaskRunner>));
        let id = queue.queue_id();
        let timeout = Duration::from_secs(5);
        let long_delay = Duration::from_secs(30);
        let (entered, boot_started) = mpsc::channel();
        let (proceed, resume) = mpsc::channel();
        let (result, extracted) = mpsc::channel();
        let (installed, log) = mpsc::channel();
        let boot_slot = Arc::clone(&slot);
        let boot_queue = Arc::clone(&queue);
        assert!(queue.post(Box::new(move || {
            boot_slot.install(Vec::new());
            entered.send(()).unwrap();
            resume.recv_timeout(timeout).unwrap();
            let old = boot_queue.begin_migration().unwrap();
            let value = boot_slot.extract(old.as_ref()).unwrap();
            result.send(value).unwrap();
        })));
        boot_started.recv_timeout(timeout).unwrap();

        let push = |n| -> Task {
            let slot = Arc::clone(&slot);
            Box::new(move || slot.with(|values: &mut Vec<_>| values.push(n)).unwrap())
        };
        assert!(queue.post(push(0)));
        let before = queue.post_delayed(long_delay, push(1025));
        let cancelled = queue.post_delayed(long_delay, push(2000));
        proceed.send(()).unwrap();
        let value = extracted.recv_timeout(timeout).unwrap();
        assert_eq!(queue.queue_id(), id);
        assert!(!queue.runs_on_current_thread());
        thread::scope(|scope| {
            scope.spawn(|| {
                for n in 1..=1024 {
                    assert!(queue.post(push(n)));
                }
            });
        });
        let during = queue.post_delayed(long_delay * 2, push(1026));
        cancelled.cancel();
        slot.install_migrated(platform.as_ref(), value);
        queue.complete_migration(Arc::clone(&platform) as Arc<dyn TaskRunner>);
        assert_eq!(queue.queue_id(), id);
        assert!(queue.runs_on_current_thread());

        while platform.run_next() {}
        assert!(before.is_pending() && during.is_pending());
        assert_eq!(slot.with(|values| values.len()), Some(1025));
        platform.advance(long_delay * 2);
        assert!(queue.post(Box::new(move || {
            installed.send(slot.with(std::mem::take).unwrap()).unwrap();
        })));
        while platform.run_next() {}
        assert_eq!(
            log.recv_timeout(timeout).unwrap(),
            (0..=1026).collect::<Vec<_>>()
        );
        assert!(!before.is_pending() && !during.is_pending());
    }

    #[test]
    fn a_thread_affine_slot_is_created_and_dropped_on_the_runner() {
        struct Local {
            _thread_affine: Rc<()>,
            owner: ThreadId,
            done: mpsc::Sender<ThreadId>,
        }

        impl Drop for Local {
            fn drop(&mut self) {
                assert_eq!(thread::current().id(), self.owner);
                self.done.send(self.owner).unwrap();
            }
        }

        let runner = ThreadTaskRunner::start("slot-test").unwrap();
        let slot = Arc::new(ThreadBound::new(Arc::clone(&runner) as Arc<dyn TaskRunner>));
        let (done, ended) = mpsc::channel();
        let (ready, initialized) = mpsc::channel();
        runner.post(Box::new({
            let slot = Arc::clone(&slot);
            move || {
                let owner = thread::current().id();
                slot.install(Local {
                    _thread_affine: Rc::new(()),
                    owner,
                    done,
                });
                assert_eq!(slot.with(|local| local.owner), Some(owner));
                ready.send(owner).unwrap();
            }
        }));
        let owner = initialized.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(slot);
        assert_eq!(ended.recv_timeout(Duration::from_secs(2)).unwrap(), owner);
    }

    #[test]
    fn cancelled_timers_invoke_cancel_hook_and_drop_closures_immediately() {
        let ran = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let hooked = Arc::new(AtomicBool::new(false));

        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        // 1. ManualTaskRunner removes cancelled timer and drops its closure immediately.
        let manual = ManualTaskRunner::default();
        let ran_m = Arc::clone(&ran);
        let flag = DropFlag(Arc::clone(&dropped));
        let handle = manual.post_delayed(
            Duration::from_secs(60),
            Box::new(move || {
                let _keep = flag;
                ran_m.store(true, Ordering::Release);
            }),
        );
        handle.cancel();
        assert!(dropped.load(Ordering::Acquire));
        assert!(manual.state.lock().unwrap().1.delayed.is_empty());
        manual.advance(Duration::from_secs(120));
        assert!(!manual.run_next());
        assert!(!ran.load(Ordering::Acquire));

        // 2. ThreadTaskRunner removes cancelled timer immediately and drops its closure.
        let thread_dropped = Arc::new(AtomicBool::new(false));
        let thread_runner = ThreadTaskRunner::start("cancel-timer-test").unwrap();
        let flag2 = DropFlag(Arc::clone(&thread_dropped));
        let h2 = thread_runner.post_delayed(
            Duration::from_secs(60),
            Box::new(move || {
                let _keep = flag2;
                panic!("cancelled ThreadTaskRunner timer must not run");
            }),
        );
        h2.cancel();
        assert!(thread_dropped.load(Ordering::Acquire));
        assert!(runner_lock(&thread_runner.queue.tasks).delayed.is_empty());
        thread_runner.shutdown_and_join().unwrap();

        // 3. PlatformTaskRunner::new_cancellable invokes CancelHook once on cancel.
        let hooked_cb = Arc::clone(&hooked);
        let platform = PlatformTaskRunner::new_cancellable(
            Arc::new(|_| {}),
            move |_delay, _task| {
                let hooked_cb = Arc::clone(&hooked_cb);
                Some(Box::new(move || {
                    hooked_cb.store(true, Ordering::Release);
                }))
            },
            || true,
        );
        let h3 = platform.post_delayed(Duration::from_secs(10), Box::new(|| {}));
        h3.cancel();
        assert!(hooked.load(Ordering::Acquire));
    }
}

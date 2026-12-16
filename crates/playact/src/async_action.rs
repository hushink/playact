//! Async/remote actions: ticks only poll the task and never block the logic
//! frame.
//!
//! The engine is not tied to any async runtime:
//! - [`AsyncTask`] is a runtime-agnostic task handle; users can implement it for
//!   Tokio, futures, remote RPC, and so on;
//! - [`AsyncAction`] calls `poll` once per tick, continuing on `Running` and
//!   finishing on a terminal status;
//! - `cancel` is called on preemption; implementations should cooperatively
//!   cancel remote work where possible;
//! - the built-in [`ThreadTask`] runs blocking calls or remote requests on a
//!   bounded worker [`ThreadPool`] and uses [`CancellationToken`] for
//!   cooperative cancellation; a task cancelled while queued is not executed.

use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Maximum number of tasks queued by a [`ThreadPool`] before new tasks fail
/// immediately (their [`ThreadTask::poll`] returns `Failure`).
const QUEUE_CAPACITY: usize = 1024;

/// A bounded pool of worker threads used by [`ThreadTask`].
///
/// [`ThreadTask::spawn`] uses a process-wide default pool; construct a
/// `ThreadPool` to isolate a group of tasks or to cap its concurrency.
pub struct ThreadPool {
    sender: SyncSender<Job>,
}

impl ThreadPool {
    /// Creates a pool with `max_workers` worker threads and a bounded queue.
    ///
    /// At most `max_workers` tasks run concurrently; additional tasks wait in
    /// the queue. If the queue is full, spawning fails and the task reports
    /// `Failure` on its first poll.
    #[must_use]
    pub fn new(max_workers: usize) -> Self {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let receiver = Arc::new(Mutex::new(receiver));
        for index in 0..max_workers.max(1) {
            let receiver = Arc::clone(&receiver);
            let _ = thread::Builder::new()
                .name(format!("playact-worker-{index}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let guard =
                                receiver.lock().unwrap_or_else(|poison| poison.into_inner());
                            guard.recv()
                        };
                        match job {
                            Ok(job) => {
                                // A panicking task must not take the worker down; the
                                // task's result sender is dropped and poll reports
                                // Failure.
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                            }
                            Err(_) => break,
                        }
                    }
                });
        }
        Self { sender }
    }

    /// Spawns one task on this pool.
    pub fn spawn<F>(&self, work: F) -> ThreadTask
    where
        F: FnOnce(CancellationToken) -> Status + Send + 'static,
    {
        ThreadTask::spawn_in(self, work)
    }
}

fn global_pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let workers = thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(4)
            .clamp(1, 8);
        ThreadPool::new(workers)
    })
}

use crate::composite::{Threshold, validate_parallel_thresholds};
use crate::context::Context;
use crate::error::BuildError;
use crate::leaf::StateHooks;
use crate::node::{Kind, Node};
use crate::snapshot::state;
use crate::status::Status;
use crate::time::Time;

const ASYNC_STATE_MAGIC: &[u8; 4] = b"PAAS";
const ASYNC_STATE_VERSION: u8 = 1;

/// A runtime-agnostic async task handle.
///
/// `poll` is called once per logic frame; `cancel` is called when the action is
/// preempted or reset. Cancellation is cooperative: implementations should stop
/// remote work as soon as possible and discard its result.
pub trait AsyncTask: Send {
    /// Advances the task; `Running` means it has not finished yet.
    fn poll(&mut self) -> Status;

    /// Requests cancellation. The engine drops the task afterwards;
    /// implementations should be idempotent.
    fn cancel(&mut self);

    /// Exports in-flight task state for snapshots.
    ///
    /// The default returns `None`, meaning the task's progress cannot be
    /// serialized (snapshot restore starts a fresh task from the start
    /// closure). Implementations that return `Some` must also implement
    /// [`AsyncTask::load_state`].
    fn save_state(&self) -> Option<Vec<u8>> {
        None
    }

    /// Restores state produced by [`AsyncTask::save_state`].
    ///
    /// Returns whether the state was accepted. Called when a restored
    /// [`AsyncAction`] recreates its task on the next tick.
    fn load_state(&mut self, _state: &[u8]) -> bool {
        false
    }

    /// Whether this task notifies the blackboard wake notifier when it
    /// completes while a tick is waiting.
    ///
    /// Returning `true` lets [`AsyncAction`] and async composites register an
    /// event wake hint instead of forcing immediate polling. Tasks that return
    /// `false` (the default) keep polling behavior.
    fn is_event_driven(&self) -> bool {
        false
    }
}

/// A cooperative cancellation signal.
///
/// Besides polling [`is_cancelled`](CancellationToken::is_cancelled), a task
/// that blocks can wait on the token with [`wait`](CancellationToken::wait) or
/// [`wait_timeout`](CancellationToken::wait_timeout); cancelling wakes every
/// waiter.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    inner: Arc<CancelState>,
}

#[derive(Debug, Default)]
struct CancelState {
    cancelled: Mutex<bool>,
    wake: Condvar,
}

impl CancellationToken {
    /// Creates a token that is not yet cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation; idempotent. Wakes every thread waiting on the
    /// token.
    pub fn cancel(&self) {
        let mut cancelled = self
            .inner
            .cancelled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *cancelled = true;
        drop(cancelled);
        self.inner.wake.notify_all();
    }

    /// Whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self
            .inner
            .cancelled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Blocks until cancellation is requested.
    pub fn wait(&self) {
        let mut cancelled = self
            .inner
            .cancelled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while !*cancelled {
            cancelled = self
                .inner
                .wake
                .wait(cancelled)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Waits up to `timeout` for cancellation.
    ///
    /// Returns `true` when the token is cancelled, `false` on timeout.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut cancelled = self
            .inner
            .cancelled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        loop {
            if *cancelled {
                return true;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .inner
                .wake
                .wait_timeout(cancelled, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
            cancelled = next;
        }
    }
}

/// A task that performs blocking or remote work on a pooled worker thread.
///
/// The worker only runs `work` and reports the `Status` through a channel; the
/// tick side only calls `try_recv`, so it never blocks. `cancel` sets the
/// [`CancellationToken`], and `work` should check the token and exit promptly.
/// A task cancelled while still queued is not executed at all.
///
/// [`ThreadTask::spawn`] submits to a process-wide default [`ThreadPool`]
/// (one to eight workers). Use [`ThreadTask::spawn_in`] to share a dedicated
/// pool or a stricter concurrency limit.
pub struct ThreadTask {
    result: Receiver<Status>,
    cancel: CancellationToken,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ThreadTask {
    /// Submits `work` to the process-wide default [`ThreadPool`].
    ///
    /// If the pool queue is full, the task reports `Failure` on its first poll.
    #[must_use]
    pub fn spawn<F>(work: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Status + Send + 'static,
    {
        Self::spawn_in_with_wake(global_pool(), work, None)
    }

    /// Submits `work` to the process-wide default [`ThreadPool`] and notifies
    /// `wake` when the worker finishes.
    ///
    /// Capture `wake` from [`Context::wake_notifier`] inside an async action
    /// start closure so the driver can sleep until the task completes. When
    /// `wake` is `Some`, the task reports
    /// [`AsyncTask::is_event_driven`] as `true`.
    #[must_use]
    pub fn spawn_with_wake<F>(work: F, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self
    where
        F: FnOnce(CancellationToken) -> Status + Send + 'static,
    {
        Self::spawn_in_with_wake(global_pool(), work, wake)
    }

    /// Submits `work` to `pool`.
    ///
    /// If the push to the bounded queue fails, the task reports `Failure` on
    /// its first poll instead of blocking the caller.
    #[must_use]
    pub fn spawn_in<F>(pool: &ThreadPool, work: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Status + Send + 'static,
    {
        Self::spawn_in_with_wake(pool, work, None)
    }

    /// Submits `work` to `pool` and notifies `wake` when the worker finishes.
    #[must_use]
    pub fn spawn_in_with_wake<F>(
        pool: &ThreadPool,
        work: F,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self
    where
        F: FnOnce(CancellationToken) -> Status + Send + 'static,
    {
        let (sender, receiver) = mpsc::channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let job_wake = wake.clone();
        let job: Job = Box::new(move || {
            let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                if token.is_cancelled() {
                    Status::Failure
                } else {
                    work(token)
                }
            }))
            .unwrap_or(Status::Failure);
            let _ = sender.send(status);
            if let Some(wake) = &job_wake {
                wake();
            }
        });
        let _ = pool.sender.try_send(job);
        Self {
            result: receiver,
            cancel,
            wake,
        }
    }
}

impl AsyncTask for ThreadTask {
    fn poll(&mut self) -> Status {
        match self.result.try_recv() {
            Ok(status) => status,
            Err(TryRecvError::Empty) => Status::Running,
            Err(TryRecvError::Disconnected) => Status::Failure,
        }
    }

    fn cancel(&mut self) {
        self.cancel.cancel();
    }

    fn is_event_driven(&self) -> bool {
        self.wake.is_some()
    }
}

impl Drop for ThreadTask {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[cfg(feature = "tokio")]
struct TaskCompletion {
    sender: Option<tokio::sync::oneshot::Sender<Status>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[cfg(feature = "tokio")]
impl TaskCompletion {
    fn send(mut self, status: Status) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(status);
        }
        self.wake_now();
    }

    fn wake_now(&mut self) {
        if let Some(wake) = self.wake.take() {
            wake();
        }
    }
}

#[cfg(feature = "tokio")]
impl Drop for TaskCompletion {
    fn drop(&mut self) {
        self.sender.take();
        self.wake_now();
    }
}

/// A task handle that runs async work on a Tokio runtime.
///
/// The task runs inside Tokio and the tick side only calls `try_recv`;
/// `cancel` / drop call `JoinHandle::abort`. The future must map business errors
/// to `Status` itself.
///
/// Calling [`TokioTask::spawn`] outside a Tokio runtime does not panic; it
/// returns a task that immediately returns `Failure`. Alternatively, pass an
/// explicit handle to [`TokioTask::spawn_on`].
#[cfg(feature = "tokio")]
pub struct TokioTask {
    result: tokio::sync::oneshot::Receiver<Status>,
    handle: Option<tokio::task::JoinHandle<()>>,
    event_driven: bool,
}

#[cfg(feature = "tokio")]
impl TokioTask {
    /// Spawns on the current Tokio runtime.
    #[must_use]
    pub fn spawn<F>(future: F) -> Self
    where
        F: core::future::Future<Output = Status> + Send + 'static,
    {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => Self::spawn_on(&handle, future),
            Err(_) => Self::failed(),
        }
    }

    /// Spawns on the current Tokio runtime and notifies `wake` on completion.
    #[must_use]
    pub fn spawn_with_wake<F>(future: F, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self
    where
        F: core::future::Future<Output = Status> + Send + 'static,
    {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => Self::spawn_on_with_wake(&handle, future, wake),
            Err(_) => Self::failed(),
        }
    }

    /// Spawns on the given runtime handle; the runtime must still be alive.
    #[must_use]
    pub fn spawn_on<F>(handle: &tokio::runtime::Handle, future: F) -> Self
    where
        F: core::future::Future<Output = Status> + Send + 'static,
    {
        Self::spawn_on_with_wake(handle, future, None)
    }

    /// Spawns on the given runtime handle and notifies `wake` on completion.
    #[must_use]
    pub fn spawn_on_with_wake<F>(
        handle: &tokio::runtime::Handle,
        future: F,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self
    where
        F: core::future::Future<Output = Status> + Send + 'static,
    {
        let event_driven = wake.is_some();
        let (sender, result) = tokio::sync::oneshot::channel();
        let completion = TaskCompletion {
            sender: Some(sender),
            wake,
        };
        let join = handle.spawn(async move {
            let status = future.await;
            completion.send(status);
        });

        Self {
            result,
            handle: Some(join),
            event_driven,
        }
    }

    fn failed() -> Self {
        let (sender, result) = tokio::sync::oneshot::channel::<Status>();
        drop(sender);
        Self {
            result,
            handle: None,
            event_driven: false,
        }
    }
}

#[cfg(feature = "tokio")]
impl AsyncTask for TokioTask {
    fn poll(&mut self) -> Status {
        match self.result.try_recv() {
            Ok(status) => status,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Status::Running,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Status::Failure,
        }
    }

    fn cancel(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }

    fn is_event_driven(&self) -> bool {
        self.event_driven
    }
}

#[cfg(feature = "tokio")]
impl Drop for TokioTask {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

type StartFn<W> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) -> Box<dyn AsyncTask> + Send>;

/// An async/remote action leaf.
///
/// The first tick calls `start` to create the task; subsequent ticks poll it.
/// The action ends once the task returns a terminal status, and a new task is
/// created on the next activation. `cancel` is called on preemption or reset.
pub struct AsyncAction<W> {
    name: String,
    start: StartFn<W>,
    task: Option<Box<dyn AsyncTask>>,
    state: Option<StateHooks>,
    pending_task_state: Option<Vec<u8>>,
}

impl<W> AsyncAction<W> {
    /// Constructs from a name and a task factory.
    pub fn new<F>(name: impl Into<String>, start: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Box<dyn AsyncTask> + Send + 'static,
    {
        Self {
            name: name.into(),
            start: Box::new(start),
            task: None,
            state: None,
            pending_task_state: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Registers callbacks that export and restore closure/surrounding state
    /// for snapshots; see [`crate::Action::with_state`].
    ///
    /// If the active [`AsyncTask`] implements [`AsyncTask::save_state`], its
    /// in-flight state is saved alongside the user state and restored when the
    /// next tick recreates the task. A task that does not implement task
    /// snapshots starts fresh after a restore.
    #[must_use]
    pub fn with_state<S, L>(mut self, save: S, load: L) -> Self
    where
        S: Fn() -> Vec<u8> + Send + 'static,
        L: FnMut(&[u8]) -> bool + Send + 'static,
    {
        self.state = Some(StateHooks::new(save, load));
        self
    }

    fn encode_state(&self) -> Option<Vec<u8>> {
        if self.task.is_none() && self.pending_task_state.is_none() {
            return self.state.as_ref().map(StateHooks::save);
        }
        let user = self.state.as_ref().map(StateHooks::save);
        let task = self
            .task
            .as_ref()
            .and_then(|task| task.save_state())
            .or_else(|| self.pending_task_state.clone());
        let payload = state::encode(&(ASYNC_STATE_VERSION, user, task));
        let mut bytes = Vec::with_capacity(ASYNC_STATE_MAGIC.len() + payload.len());
        bytes.extend_from_slice(ASYNC_STATE_MAGIC);
        bytes.extend_from_slice(&payload);
        Some(bytes)
    }

    fn decode_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.starts_with(ASYNC_STATE_MAGIC) {
            let Some((version, user, task)) = state::decode::<(u8, Option<Vec<u8>>, Option<Vec<u8>>)>(
                &bytes[ASYNC_STATE_MAGIC.len()..],
            ) else {
                return false;
            };
            if version != ASYNC_STATE_VERSION {
                return false;
            }
            if let Some(user) = user {
                let Some(hooks) = &mut self.state else {
                    return false;
                };
                if !hooks.load(&user) {
                    return false;
                }
            }
            if let Some(mut active) = self.task.take() {
                active.cancel();
            }
            self.pending_task_state = task;
            true
        } else {
            match &mut self.state {
                Some(hooks) => hooks.load(bytes),
                None => false,
            }
        }
    }
}

impl<W> Node<W> for AsyncAction<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.task.is_none() {
            let mut task = (self.start)(ctx);
            if let Some(pending) = self.pending_task_state.take()
                && !task.load_state(&pending)
            {
                task.cancel();
                return Status::Failure;
            }
            self.task = Some(task);
        }

        let status = match &mut self.task {
            Some(task) => task.poll(),
            None => Status::Failure,
        };

        if status.is_running()
            && self
                .task
                .as_ref()
                .is_some_and(|task| task.is_event_driven())
        {
            ctx.wake_on_event();
        }
        if status.is_terminal() {
            self.task = None;
        }

        status
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.pending_task_state = None;
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
    }

    fn reset(&mut self) {
        self.pending_task_state = None;
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AsyncAction
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }
}

const ASYNC_SEQUENCE_STATE_VERSION: u8 = 3;
const ASYNC_FALLBACK_STATE_VERSION: u8 = 4;
const ASYNC_PARALLEL_STATE_VERSION: u8 = 3;
const ASYNC_RACE_STATE_VERSION: u8 = 2;
const ASYNC_TIMEOUT_STATE_VERSION: u8 = 1;

fn status_to_state_byte(status: Status) -> u8 {
    match status {
        Status::Success => 0,
        Status::Failure => 1,
        Status::Running => 2,
        Status::Skipped => 3,
    }
}

fn status_from_state_byte(value: u8) -> Option<Status> {
    match value {
        0 => Some(Status::Success),
        1 => Some(Status::Failure),
        2 => Some(Status::Running),
        3 => Some(Status::Skipped),
        _ => None,
    }
}

/// A reusable factory for one async task step used by async composites.
///
/// The starter is called once per activation to create an independent
/// [`AsyncTask`], mirroring the start closure of [`AsyncAction`].
pub struct AsyncTaskStarter<W> {
    start: StartFn<W>,
}

impl<W> AsyncTaskStarter<W> {
    /// Creates a starter from a task factory.
    pub fn new<F>(start: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Box<dyn AsyncTask> + Send + 'static,
    {
        Self {
            start: Box::new(start),
        }
    }

    fn start(&mut self, ctx: &mut Context<'_, W>) -> Box<dyn AsyncTask> {
        (self.start)(ctx)
    }
}

/// Async sequence: runs task starters in order until one fails.
///
/// Each step's task is started on demand; when it returns `Success` the next
/// step starts in the same tick. A `Failure` stops the sequence and returns
/// `Failure`; all steps succeeding returns `Success`. The next activation starts
/// from the first step again. An empty sequence returns `Success`.
pub struct AsyncSequence<W> {
    name: String,
    steps: Vec<AsyncTaskStarter<W>>,
    current: usize,
    task: Option<Box<dyn AsyncTask>>,
    pending_task_state: Option<Vec<u8>>,
    saw_success: bool,
}

impl<W> AsyncSequence<W> {
    /// Creates the composite from its task starters.
    #[must_use]
    pub fn new(steps: Vec<AsyncTaskStarter<W>>) -> Self {
        Self {
            name: String::from("AsyncSequence"),
            steps,
            current: 0,
            task: None,
            pending_task_state: None,
            saw_success: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn encode_state(&self) -> Option<Vec<u8>> {
        let task_state = self
            .task
            .as_ref()
            .and_then(|task| task.save_state())
            .or_else(|| self.pending_task_state.clone());
        Some(state::encode(&(
            ASYNC_SEQUENCE_STATE_VERSION,
            self.current,
            self.saw_success,
            task_state,
        )))
    }

    fn decode_state(&mut self, bytes: &[u8]) -> bool {
        let Some((version, current, saw_success, task_state)) =
            state::decode::<(u8, usize, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if version != ASYNC_SEQUENCE_STATE_VERSION {
            return false;
        }
        if (!self.steps.is_empty() && current >= self.steps.len())
            || (self.steps.is_empty() && current != 0)
        {
            return false;
        }
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
        self.current = current;
        self.pending_task_state = task_state;
        self.saw_success = saw_success;
        true
    }
}

impl<W> Node<W> for AsyncSequence<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.steps.is_empty() {
            return Status::Success;
        }
        loop {
            if self.task.is_none() {
                if self.current >= self.steps.len() {
                    self.current = 0;
                    return Status::Failure;
                }
                let mut task = self.steps[self.current].start(ctx);
                if let Some(pending) = self.pending_task_state.take()
                    && !task.load_state(&pending)
                {
                    task.cancel();
                    self.current = 0;
                    return Status::Failure;
                }
                self.task = Some(task);
            }

            let status = match &mut self.task {
                Some(task) => task.poll(),
                None => return Status::Failure,
            };
            match status {
                Status::Running => {
                    if self
                        .task
                        .as_ref()
                        .is_some_and(|task| task.is_event_driven())
                    {
                        ctx.wake_on_event();
                    }
                    return Status::Running;
                }
                Status::Success => {
                    self.saw_success = true;
                    self.task = None;
                    self.current += 1;
                    if self.current >= self.steps.len() {
                        self.current = 0;
                        self.saw_success = false;
                        return Status::Success;
                    }
                }
                Status::Skipped => {
                    self.task = None;
                    self.current += 1;
                    if self.current >= self.steps.len() {
                        let result = if self.saw_success {
                            Status::Success
                        } else {
                            Status::Skipped
                        };
                        self.current = 0;
                        self.saw_success = false;
                        self.pending_task_state = None;
                        return result;
                    }
                }
                Status::Failure => {
                    self.task = None;
                    self.current = 0;
                    self.pending_task_state = None;
                    self.saw_success = false;
                    return Status::Failure;
                }
            }
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.current = 0;
        self.saw_success = false;
        self.pending_task_state = None;
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
    }

    fn reset(&mut self) {
        self.abort_state();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AsyncSequence
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }
}

impl<W> AsyncSequence<W> {
    fn abort_state(&mut self) {
        self.current = 0;
        self.saw_success = false;
        self.pending_task_state = None;
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
    }
}

/// Async fallback: tries task starters in order until one succeeds.
///
/// A failed step advances to the next starter in the same tick; a successful
/// step returns `Success`; if every step fails the composite returns `Failure`.
/// The next activation starts from the first step again. An empty fallback
/// returns `Failure`.
pub struct AsyncFallback<W> {
    name: String,
    steps: Vec<AsyncTaskStarter<W>>,
    current: usize,
    task: Option<Box<dyn AsyncTask>>,
    pending_task_state: Option<Vec<u8>>,
    saw_failure: bool,
}

impl<W> AsyncFallback<W> {
    /// Creates the composite from its task starters.
    #[must_use]
    pub fn new(steps: Vec<AsyncTaskStarter<W>>) -> Self {
        Self {
            name: String::from("AsyncFallback"),
            steps,
            current: 0,
            task: None,
            pending_task_state: None,
            saw_failure: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn encode_state(&self) -> Option<Vec<u8>> {
        let task_state = self
            .task
            .as_ref()
            .and_then(|task| task.save_state())
            .or_else(|| self.pending_task_state.clone());
        Some(state::encode(&(
            ASYNC_FALLBACK_STATE_VERSION,
            self.current,
            self.saw_failure,
            task_state,
        )))
    }

    fn decode_state(&mut self, bytes: &[u8]) -> bool {
        let Some((version, current, saw_failure, task_state)) =
            state::decode::<(u8, usize, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if version != ASYNC_FALLBACK_STATE_VERSION {
            return false;
        }
        if (!self.steps.is_empty() && current >= self.steps.len())
            || (self.steps.is_empty() && current != 0)
        {
            return false;
        }
        self.clear_runtime();
        self.current = current;
        self.saw_failure = saw_failure;
        self.pending_task_state = task_state;
        true
    }

    fn clear_runtime(&mut self) {
        self.current = 0;
        self.saw_failure = false;
        self.pending_task_state = None;
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
    }
}

impl<W> Node<W> for AsyncFallback<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.steps.is_empty() {
            return Status::Failure;
        }
        loop {
            if self.task.is_none() {
                if self.current >= self.steps.len() {
                    self.current = 0;
                    return Status::Failure;
                }
                let mut task = self.steps[self.current].start(ctx);
                if let Some(pending) = self.pending_task_state.take()
                    && !task.load_state(&pending)
                {
                    task.cancel();
                    self.current = 0;
                    return Status::Failure;
                }
                self.task = Some(task);
            }

            let status = match &mut self.task {
                Some(task) => task.poll(),
                None => return Status::Failure,
            };
            match status {
                Status::Running => {
                    if self
                        .task
                        .as_ref()
                        .is_some_and(|task| task.is_event_driven())
                    {
                        ctx.wake_on_event();
                    }
                    return Status::Running;
                }
                Status::Success => {
                    self.task = None;
                    self.current = 0;
                    self.saw_failure = false;
                    self.pending_task_state = None;
                    return Status::Success;
                }
                Status::Skipped => {
                    self.task = None;
                    self.current += 1;
                    if self.current >= self.steps.len() {
                        let result = if self.saw_failure {
                            Status::Failure
                        } else {
                            Status::Skipped
                        };
                        self.current = 0;
                        self.saw_failure = false;
                        self.pending_task_state = None;
                        return result;
                    }
                }
                Status::Failure => {
                    self.task = None;
                    self.saw_failure = true;
                    self.current += 1;
                    if self.current >= self.steps.len() {
                        self.current = 0;
                        self.saw_failure = false;
                        self.pending_task_state = None;
                        return Status::Failure;
                    }
                }
            }
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.clear_runtime();
    }

    fn reset(&mut self) {
        self.clear_runtime();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AsyncFallback
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }
}

/// Async parallel: starts all task starters and resolves by thresholds.
///
/// By default every task must succeed and any failure fails the composite.
/// [`AsyncParallel::try_new`] accepts custom success/failure thresholds that
/// accumulate terminal task results across ticks; reaching either threshold
/// cancels remaining running tasks and restarts on the next activation. An empty
/// parallel returns `Success`.
pub struct AsyncParallel<W> {
    name: String,
    steps: Vec<AsyncTaskStarter<W>>,
    success: Threshold,
    failure: Threshold,
    tasks: Vec<Option<Box<dyn AsyncTask>>>,
    outcomes: Vec<Option<Status>>,
    pending: Vec<Option<Vec<u8>>>,
}

impl<W> AsyncParallel<W> {
    /// Creates the composite from its task starters with default thresholds
    /// (`success = All`, `failure = Any`).
    #[must_use]
    pub fn new(steps: Vec<AsyncTaskStarter<W>>) -> Self {
        Self::new_with_thresholds(steps, Threshold::All, Threshold::Any)
    }

    /// Creates the composite and validates that any `AtLeast(n)` threshold does
    /// not exceed the task count.
    pub fn try_new(
        steps: Vec<AsyncTaskStarter<W>>,
        success: Threshold,
        failure: Threshold,
    ) -> Result<Self, BuildError> {
        validate_parallel_thresholds(success, failure, steps.len())?;
        Ok(Self::new_with_thresholds(steps, success, failure))
    }

    fn new_with_thresholds(
        steps: Vec<AsyncTaskStarter<W>>,
        success: Threshold,
        failure: Threshold,
    ) -> Self {
        let len = steps.len();
        Self {
            name: String::from("AsyncParallel"),
            steps,
            success,
            failure,
            tasks: (0..len).map(|_| None).collect(),
            outcomes: (0..len).map(|_| None).collect(),
            pending: (0..len).map(|_| None).collect(),
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn clear_runtime(&mut self) {
        for task in &mut self.tasks {
            if let Some(mut task) = task.take() {
                task.cancel();
            }
        }
        self.outcomes.fill(None);
        self.pending.fill(None);
    }

    fn encode_state(&self) -> Option<Vec<u8>> {
        let entries: Vec<(Option<u8>, Option<Vec<u8>>)> = (0..self.steps.len())
            .map(|index| {
                if let Some(status) = self.outcomes[index] {
                    return (Some(status_to_state_byte(status)), None);
                }
                let task_state = self.tasks[index]
                    .as_ref()
                    .and_then(|task| task.save_state())
                    .or_else(|| self.pending[index].clone());
                (None, task_state)
            })
            .collect();
        Some(state::encode(&(ASYNC_PARALLEL_STATE_VERSION, entries)))
    }

    fn decode_state(&mut self, bytes: &[u8]) -> bool {
        let Some((version, entries)) =
            state::decode::<(u8, Vec<(Option<u8>, Option<Vec<u8>>)>)>(bytes)
        else {
            return false;
        };
        if version != ASYNC_PARALLEL_STATE_VERSION || entries.len() != self.steps.len() {
            return false;
        }
        let mut outcomes = Vec::with_capacity(entries.len());
        for (outcome, task_state) in &entries {
            if outcome.is_some() && task_state.is_some() {
                return false;
            }
            let status = match outcome {
                Some(value) => match status_from_state_byte(*value) {
                    Some(status) if status.is_terminal() => Some(status),
                    _ => return false,
                },
                None => None,
            };
            outcomes.push(status);
        }
        self.clear_runtime();
        for (index, (outcome, task_state)) in entries.into_iter().enumerate() {
            self.outcomes[index] = outcomes[index];
            if outcome.is_none() {
                self.pending[index] = task_state;
            }
        }
        true
    }
}

impl<W> Node<W> for AsyncParallel<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.steps.is_empty() {
            return Status::Success;
        }
        for index in 0..self.steps.len() {
            if self.outcomes[index].is_some() {
                continue;
            }
            if self.tasks[index].is_none() {
                let mut task = self.steps[index].start(ctx);
                if let Some(pending) = self.pending[index].take()
                    && !task.load_state(&pending)
                {
                    task.cancel();
                    self.clear_runtime();
                    return Status::Failure;
                }
                self.tasks[index] = Some(task);
            }
            let status = match &mut self.tasks[index] {
                Some(task) => task.poll(),
                None => Status::Failure,
            };
            if !status.is_running() {
                self.tasks[index] = None;
                self.outcomes[index] = Some(status);
            }
        }
        let total = self.steps.len();
        let successes = self
            .outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Some(Status::Success)))
            .count();
        let failures = self
            .outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Some(Status::Failure)))
            .count();
        let skipped = self
            .outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Some(Status::Skipped)))
            .count();
        if self.failure.is_satisfied(failures, total) {
            self.clear_runtime();
            return Status::Failure;
        }
        if successes == 0 && failures == 0 && skipped == total {
            self.clear_runtime();
            return Status::Skipped;
        }
        if self
            .success
            .is_satisfied_with_skipped(successes, skipped, total)
        {
            self.clear_runtime();
            return Status::Success;
        }
        if self.outcomes.iter().all(Option::is_some) {
            self.clear_runtime();
            return Status::Failure;
        }
        if self
            .tasks
            .iter()
            .flatten()
            .all(|task| task.is_event_driven())
        {
            ctx.wake_on_event();
        }
        Status::Running
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.clear_runtime();
    }

    fn reset(&mut self) {
        self.clear_runtime();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AsyncParallel
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }
}

/// Async race: starts all task starters and returns the first terminal result.
///
/// Tasks are polled in starter order each tick; the first terminal task wins
/// and the remaining running tasks are cancelled. An empty race returns
/// `Failure`. The next activation starts all tasks again.
pub struct AsyncRace<W> {
    name: String,
    steps: Vec<AsyncTaskStarter<W>>,
    tasks: Vec<Option<Box<dyn AsyncTask>>>,
    pending: Vec<Option<Vec<u8>>>,
    skipped: Vec<bool>,
}

impl<W> AsyncRace<W> {
    /// Creates the composite from its task starters.
    #[must_use]
    pub fn new(steps: Vec<AsyncTaskStarter<W>>) -> Self {
        let len = steps.len();
        Self {
            name: String::from("AsyncRace"),
            steps,
            tasks: (0..len).map(|_| None).collect(),
            pending: (0..len).map(|_| None).collect(),
            skipped: alloc::vec![false; len],
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn clear_runtime(&mut self) {
        for task in &mut self.tasks {
            if let Some(mut task) = task.take() {
                task.cancel();
            }
        }
        self.pending.fill(None);
        self.skipped.fill(false);
    }

    fn encode_state(&self) -> Option<Vec<u8>> {
        let states: Vec<(Option<Vec<u8>>, bool)> = (0..self.steps.len())
            .map(|index| {
                let task_state = self.tasks[index]
                    .as_ref()
                    .and_then(|task| task.save_state())
                    .or_else(|| self.pending[index].clone());
                (task_state, self.skipped[index])
            })
            .collect();
        Some(state::encode(&(ASYNC_RACE_STATE_VERSION, states)))
    }

    fn decode_state(&mut self, bytes: &[u8]) -> bool {
        let Some((version, states)) = state::decode::<(u8, Vec<(Option<Vec<u8>>, bool)>)>(bytes)
        else {
            return false;
        };
        if version != ASYNC_RACE_STATE_VERSION || states.len() != self.steps.len() {
            return false;
        }
        if states
            .iter()
            .any(|(task_state, skipped)| task_state.is_some() && *skipped)
        {
            return false;
        }
        self.clear_runtime();
        for (index, (task_state, skipped)) in states.into_iter().enumerate() {
            self.pending[index] = task_state;
            self.skipped[index] = skipped;
        }
        true
    }
}

impl<W> Node<W> for AsyncRace<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.steps.is_empty() {
            return Status::Failure;
        }
        for index in 0..self.steps.len() {
            if self.skipped[index] {
                continue;
            }
            if self.tasks[index].is_none() {
                let mut task = self.steps[index].start(ctx);
                if let Some(pending) = self.pending[index].take()
                    && !task.load_state(&pending)
                {
                    task.cancel();
                    self.clear_runtime();
                    return Status::Failure;
                }
                self.tasks[index] = Some(task);
            }
            let status = match &mut self.tasks[index] {
                Some(task) => task.poll(),
                None => Status::Failure,
            };
            match status {
                Status::Running => {}
                Status::Skipped => {
                    self.tasks[index] = None;
                    self.skipped[index] = true;
                }
                Status::Success | Status::Failure => {
                    self.tasks[index] = None;
                    self.clear_runtime();
                    return status;
                }
            }
        }
        if self.skipped.iter().all(|skipped| *skipped) {
            self.clear_runtime();
            return Status::Skipped;
        }
        if self
            .tasks
            .iter()
            .flatten()
            .all(|task| task.is_event_driven())
        {
            ctx.wake_on_event();
        }
        Status::Running
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.clear_runtime();
    }

    fn reset(&mut self) {
        self.clear_runtime();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AsyncRace
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }
}

/// Runs one async task starter with a virtual-time timeout.
///
/// The first tick starts the timer and task. If the task reaches a terminal
/// status before the timeout, its status is returned. Once
/// `now - start >= duration` the task is cancelled and `Failure` is returned;
/// with `duration == 0` the first tick fails without starting the task.
/// Event-driven tasks register both an event wake hint and the timeout deadline.
pub struct AsyncTimeout<W> {
    name: String,
    step: AsyncTaskStarter<W>,
    duration: Duration,
    started: Option<Duration>,
    task: Option<Box<dyn AsyncTask>>,
    pending_task_state: Option<Vec<u8>>,
}

impl<W> AsyncTimeout<W> {
    /// Creates the composite for a duration and task starter.
    #[must_use]
    pub fn new(duration: Duration, step: AsyncTaskStarter<W>) -> Self {
        Self {
            name: String::from("AsyncTimeout"),
            step,
            duration,
            started: None,
            task: None,
            pending_task_state: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The configured timeout duration.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    fn clear_runtime(&mut self) {
        self.started = None;
        self.pending_task_state = None;
        if let Some(mut task) = self.task.take() {
            task.cancel();
        }
    }

    fn encode_state(&self) -> Option<Vec<u8>> {
        let task_state = self
            .task
            .as_ref()
            .and_then(|task| task.save_state())
            .or_else(|| self.pending_task_state.clone());
        Some(state::encode(&(
            ASYNC_TIMEOUT_STATE_VERSION,
            self.started,
            task_state,
        )))
    }

    fn decode_state(&mut self, bytes: &[u8]) -> bool {
        let Some((version, started, task_state)) =
            state::decode::<(u8, Option<Duration>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if version != ASYNC_TIMEOUT_STATE_VERSION {
            return false;
        }
        if started.is_none() && task_state.is_some() {
            return false;
        }
        self.clear_runtime();
        self.started = started;
        self.pending_task_state = task_state;
        true
    }
}

impl<W> Node<W> for AsyncTimeout<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let now = ctx.time().now;
        let start = *self.started.get_or_insert(now);
        if now.saturating_sub(start) >= self.duration {
            self.clear_runtime();
            return Status::Failure;
        }
        let deadline = start.saturating_add(self.duration);
        if self.task.is_none() {
            let mut task = self.step.start(ctx);
            if let Some(pending) = self.pending_task_state.take()
                && !task.load_state(&pending)
            {
                task.cancel();
                self.clear_runtime();
                return Status::Failure;
            }
            self.task = Some(task);
        }
        let status = match &mut self.task {
            Some(task) => task.poll(),
            None => Status::Failure,
        };
        match status {
            Status::Running => {
                if self
                    .task
                    .as_ref()
                    .is_some_and(|task| task.is_event_driven())
                {
                    ctx.wake_on_event();
                    ctx.wake_at(deadline);
                }
                Status::Running
            }
            terminal => {
                self.task = None;
                self.started = None;
                self.pending_task_state = None;
                terminal
            }
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.clear_runtime();
    }

    fn reset(&mut self) {
        self.clear_runtime();
    }

    fn normalize_time(&mut self, now: Time) {
        if self.started.is_some_and(|started| started > now.now) {
            self.started = Some(now.now);
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AsyncTimeout
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("duration_ms"),
            alloc::format!("{}", self.duration.as_millis())
        )]
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.decode_state(state)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn wait_returns_when_cancelled_from_another_thread() {
        let token = super::CancellationToken::new();
        let waiter = token.clone();
        let handle = std::thread::spawn(move || waiter.wait());
        std::thread::sleep(std::time::Duration::from_millis(20));
        token.cancel();
        handle.join().expect("waiter");
        assert!(token.is_cancelled());
    }

    #[test]
    fn wait_timeout_reports_the_cancellation_state() {
        let token = super::CancellationToken::new();
        assert!(!token.wait_timeout(std::time::Duration::from_millis(10)));
        token.cancel();
        assert!(token.wait_timeout(std::time::Duration::from_millis(10)));
    }

    #[test]
    fn wait_timeout_ignores_spurious_notifications() {
        let token = super::CancellationToken::new();
        let waker = token.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            waker.inner.wake.notify_all();
        });
        let started = std::time::Instant::now();
        assert!(!token.wait_timeout(std::time::Duration::from_millis(200)));
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(150),
            "spurious wakeup ended the wait early: {:?}",
            started.elapsed()
        );
        handle.join().expect("waker");
        assert!(!token.is_cancelled());
    }

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use crate::blackboard::Blackboard;

    use super::*;

    #[test]
    fn a_queued_task_cancelled_before_it_runs_is_not_executed() {
        let pool = ThreadPool::new(1);
        let (started_sender, started_receiver) = std::sync::mpsc::channel();
        let (release_sender, release_receiver) = std::sync::mpsc::channel();
        let mut blocker = ThreadTask::spawn_in(&pool, move |_| {
            let _ = started_sender.send(());
            let _ = release_receiver.recv();
            Status::Success
        });
        started_receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("blocker must start");

        let executed = Arc::new(AtomicBool::new(false));
        let executed_in_task = Arc::clone(&executed);
        let mut queued = ThreadTask::spawn_in(&pool, move |_| {
            executed_in_task.store(true, Ordering::SeqCst);
            Status::Success
        });
        queued.cancel();
        release_sender.send(()).expect("release blocker");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while blocker.poll() == Status::Running {
            assert!(
                std::time::Instant::now() < deadline,
                "blocker did not finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let status = queued.poll();
            if status != Status::Running {
                assert_eq!(status, Status::Failure);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "queued task did not settle"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !executed.load(Ordering::SeqCst),
            "a task cancelled while queued must not run"
        );
    }

    #[test]
    fn thread_pool_limits_concurrency() {
        let pool = ThreadPool::new(1);
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut tasks: Vec<ThreadTask> = (0..4)
            .map(|_| {
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                ThreadTask::spawn_in(&pool, move |_| {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    active.fetch_sub(1, Ordering::SeqCst);
                    Status::Success
                })
            })
            .collect();

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        for task in &mut tasks {
            while task.poll() == Status::Running {
                assert!(
                    std::time::Instant::now() < deadline,
                    "pool task did not finish"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    struct FakeTask {
        polls: u32,
        cancelled: Arc<AtomicBool>,
    }

    impl AsyncTask for FakeTask {
        fn poll(&mut self) -> Status {
            self.polls += 1;
            if self.polls < 2 {
                Status::Running
            } else {
                Status::Success
            }
        }

        fn cancel(&mut self) {
            self.cancelled.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn async_action_polls_and_cancels() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_for_start = Arc::clone(&cancelled);

        let mut action = AsyncAction::<()>::new("fake", move |_| {
            Box::new(FakeTask {
                polls: 0,
                cancelled: Arc::clone(&cancelled_for_start),
            }) as Box<dyn AsyncTask>
        });

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, crate::time::Time::ZERO);

        assert_eq!(action.tick(&mut ctx), Status::Running);
        assert_eq!(action.tick(&mut ctx), Status::Success);

        // Cancel after a new activation.
        assert_eq!(action.tick(&mut ctx), Status::Running);
        action.abort(&mut ctx);
        assert!(cancelled.load(Ordering::Relaxed));
    }

    #[test]
    fn thread_task_panic_still_notifies_waker() {
        let woken = Arc::new(AtomicBool::new(false));
        let woken_in_wake = Arc::clone(&woken);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            woken_in_wake.store(true, Ordering::SeqCst);
        });
        let mut task =
            ThreadTask::spawn_with_wake(|_| panic!("intentional task panic"), Some(wake));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let status = task.poll();
            if status != Status::Running {
                assert_eq!(status, Status::Failure);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "panicking task did not finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            woken.load(Ordering::SeqCst),
            "panicking ThreadTask must notify its waker"
        );
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn tokio_task_panic_still_notifies_waker() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let woken = Arc::new(AtomicBool::new(false));
            let woken_in_wake = Arc::clone(&woken);
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                woken_in_wake.store(true, Ordering::SeqCst);
            });
            let mut task =
                TokioTask::spawn_with_wake(async { panic!("intentional panic") }, Some(wake));
            for _ in 0..64 {
                tokio::task::yield_now().await;
                if woken.load(Ordering::SeqCst) {
                    break;
                }
            }
            assert!(
                woken.load(Ordering::SeqCst),
                "panicking TokioTask must notify its waker"
            );
            assert_eq!(task.poll(), Status::Failure);
        });
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn tokio_task_abort_still_notifies_waker() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let woken = Arc::new(AtomicBool::new(false));
            let woken_in_wake = Arc::clone(&woken);
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                woken_in_wake.store(true, Ordering::SeqCst);
            });
            let mut task = TokioTask::spawn_with_wake(std::future::pending::<Status>(), Some(wake));
            task.cancel();
            for _ in 0..64 {
                tokio::task::yield_now().await;
                if woken.load(Ordering::SeqCst) {
                    break;
                }
            }
            assert!(
                woken.load(Ordering::SeqCst),
                "aborted TokioTask must notify its waker"
            );
        });
    }

    #[test]
    fn thread_task_completes_without_blocking_tick() {
        let mut action = AsyncAction::<()>::new("thread", |_| {
            Box::new(ThreadTask::spawn(|_| Status::Success)) as Box<dyn AsyncTask>
        });

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, crate::time::Time::ZERO);

        let mut status = action.tick(&mut ctx);
        for _ in 0..2_000 {
            if status.is_terminal() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
            status = action.tick(&mut ctx);
        }

        assert_eq!(status, Status::Success);
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn tokio_task_completes_on_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");

        runtime.block_on(async {
            let mut task = TokioTask::spawn(async { Status::Success });
            let mut status = task.poll();
            for _ in 0..64 {
                if status.is_terminal() {
                    break;
                }
                tokio::task::yield_now().await;
                status = task.poll();
            }
            assert_eq!(status, Status::Success);
        });
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn tokio_task_cancels() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");

        runtime.block_on(async {
            let mut task = TokioTask::spawn(std::future::pending::<Status>());
            task.cancel();

            let mut status = task.poll();
            for _ in 0..64 {
                if status.is_terminal() {
                    break;
                }
                tokio::task::yield_now().await;
                status = task.poll();
            }
            assert_eq!(status, Status::Failure);
        });
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn tokio_task_outside_runtime_fails() {
        let mut task = TokioTask::spawn(async { Status::Success });
        assert_eq!(task.poll(), Status::Failure);
    }
}

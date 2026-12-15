use std::sync::Arc;

use futures_channel::mpsc;
use futures_util::{SinkExt as _, StreamExt as _};

use impasto::{CancelToken, ImpastoError, Runtime, Task, TaskError, macro_support::scoped};

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: Option<u64>,
    pub max_body_bytes: usize,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET".into(),
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
            timeout_ms: Some(30_000),
            max_body_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, ImpastoError)]
#[impasto(scope = "impasto:http")]
pub struct HttpError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for HttpError {}

#[derive(Debug)]
pub enum HttpChunk {
    Head {
        status: u16,
        url: String,
        redirected: bool,
        headers: Vec<(String, String)>,
    },
    Bytes(Vec<u8>),
}

pub struct HttpStream {
    items: mpsc::Receiver<Result<HttpChunk, HttpError>>,
    task: Task<()>,
    cancel: Option<CancelToken>,
}

impl HttpStream {
    pub async fn next(&mut self) -> Option<Result<HttpChunk, HttpError>> {
        self.items.next().await
    }
}

impl Drop for HttpStream {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        self.task.abort();
    }
}

#[doc(hidden)]
pub struct HttpStreamSender {
    items: mpsc::Sender<Result<HttpChunk, HttpError>>,
    cancel: CancelToken,
}

impl HttpStreamSender {
    pub async fn send(&mut self, piece: Result<HttpChunk, HttpError>) -> bool {
        matches!(
            scoped(self.items.send(piece), self.cancel.clone(), None).await,
            Some(Ok(()))
        )
    }
}

use std::future::Future;
use std::pin::Pin;

type Perform = dyn Fn(HttpRequest, CancelToken) -> Result<HttpResponse, HttpError> + Send + Sync;
type AsyncPerform = dyn Fn(
        HttpRequest,
        CancelToken,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + Send>>
    + Send
    + Sync;
type Stream = dyn Fn(HttpRequest, CancelToken, HttpStreamSender) + Send + Sync;
type AsyncStream = dyn Fn(HttpRequest, CancelToken, HttpStreamSender) -> Pin<Box<dyn Future<Output = ()> + Send>>
    + Send
    + Sync;

#[derive(Clone)]
enum PerformBackend {
    Blocking(Arc<Perform>),
    Async(Arc<AsyncPerform>),
}

#[derive(Clone)]
enum StreamBackend {
    Blocking(Arc<Stream>),
    Async(Arc<AsyncStream>),
}

#[derive(Clone)]
pub struct HttpClient {
    runtime: Runtime,
    perform: PerformBackend,
    stream: Option<StreamBackend>,
}

struct AbortTask<T> {
    task: Task<T>,
    cancel: Option<CancelToken>,
}

impl<T> Drop for AbortTask<T> {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        self.task.abort();
    }
}

impl HttpClient {
    pub fn new(
        runtime: Runtime,
        perform: impl Fn(HttpRequest, CancelToken) -> Result<HttpResponse, HttpError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            runtime,
            perform: PerformBackend::Blocking(Arc::new(perform)),
            stream: None,
        }
    }

    #[doc(hidden)]
    pub fn new_async<F, Fut>(runtime: Runtime, perform: F) -> Self
    where
        F: Fn(HttpRequest, CancelToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<HttpResponse, HttpError>> + Send + 'static,
    {
        Self {
            runtime,
            perform: PerformBackend::Async(Arc::new(move |req, cancel| {
                Box::pin(perform(req, cancel))
            })),
            stream: None,
        }
    }

    #[doc(hidden)]
    pub fn with_stream(
        mut self,
        stream: impl Fn(HttpRequest, CancelToken, HttpStreamSender) + Send + Sync + 'static,
    ) -> Self {
        self.stream = Some(StreamBackend::Blocking(Arc::new(stream)));
        self
    }

    #[doc(hidden)]
    pub fn with_async_stream<F, Fut>(mut self, stream: F) -> Self
    where
        F: Fn(HttpRequest, CancelToken, HttpStreamSender) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.stream = Some(StreamBackend::Async(Arc::new(
            move |req, cancel, sender| Box::pin(stream(req, cancel, sender)),
        )));
        self
    }

    pub async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let mut task = match &self.perform {
            PerformBackend::Blocking(transport) => {
                let transport = Arc::clone(transport);
                AbortTask {
                    task: self
                        .runtime
                        .spawn_blocking_with_cancel(move |token| transport(request, token)),
                    cancel: None,
                }
            }
            PerformBackend::Async(transport) => {
                let transport = Arc::clone(transport);
                let cancel = CancelToken::new();
                let cancel_for_task = cancel.clone();
                AbortTask {
                    task: self
                        .runtime
                        .spawn(async move { transport(request, cancel_for_task).await }),
                    cancel: Some(cancel),
                }
            }
        };
        (&mut task.task).await.map_err(|error| HttpError {
            code: match error {
                TaskError::Cancelled => "canceled",
                TaskError::Unavailable => "unavailable",
            },
            message: error.to_string(),
        })?
    }

    pub fn stream(&self, request: HttpRequest) -> Result<HttpStream, HttpError> {
        let backend = self.stream.as_ref().cloned().ok_or_else(|| HttpError {
            code: "unavailable",
            message: "the host does not provide an HTTP stream".into(),
        })?;
        let (send, items) = mpsc::channel(4);
        let (task, cancel) = match backend {
            StreamBackend::Blocking(transport) => (
                self.runtime.spawn_blocking_with_cancel(move |cancel| {
                    transport(
                        request,
                        cancel.clone(),
                        HttpStreamSender {
                            items: send,
                            cancel,
                        },
                    );
                }),
                None,
            ),
            StreamBackend::Async(transport) => {
                let cancel = CancelToken::new();
                let cancel_for_task = cancel.clone();
                let sender = HttpStreamSender {
                    items: send,
                    cancel: cancel.clone(),
                };
                (
                    self.runtime
                        .spawn(async move { transport(request, cancel_for_task, sender).await }),
                    Some(cancel),
                )
            }
        };
        Ok(HttpStream {
            items,
            task,
            cancel,
        })
    }
}

//! Single-object, memory-only WebDAV endpoint for desktop sync controls.
use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

#[derive(Default)]
struct Store {
    document: Option<Bytes>,
    revision: u64,
    reject_next: bool,
}

type Shared = Arc<Mutex<Store>>;

async fn read(State(store): State<Shared>) -> Response {
    let mut data = store.lock().unwrap();
    if std::mem::take(&mut data.reject_next) {
        return (StatusCode::SERVICE_UNAVAILABLE, "private-provider-body").into_response();
    }
    match &data.document {
        None => StatusCode::NOT_FOUND.into_response(),
        Some(bytes) => (
            [(header::ETAG, format!("\"{}\"", data.revision))],
            bytes.clone(),
        )
            .into_response(),
    }
}

async fn write(State(store): State<Shared>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let mut data = store.lock().unwrap();
    let matches = if data.document.is_some() {
        headers
            .get(header::IF_MATCH)
            .is_some_and(|tag| tag == &format!("\"{}\"", data.revision))
    } else {
        headers
            .get(header::IF_NONE_MATCH)
            .is_some_and(|tag| tag == "*")
    };
    if !matches {
        return StatusCode::PRECONDITION_FAILED;
    }
    data.document = Some(body);
    data.revision += 1;
    StatusCode::NO_CONTENT
}

pub struct WebDavFixture {
    pub endpoint: String,
    store: Shared,
    task: JoinHandle<()>,
}

impl WebDavFixture {
    pub fn start() -> Self {
        let runtime = crate::backend::runtime().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let endpoint = format!("http://{}/sync.json", listener.local_addr().unwrap());
        let store = Shared::default();
        let app = Router::new()
            .route("/sync.json", get(read).put(write))
            .with_state(store.clone());
        let task = runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            endpoint,
            store,
            task,
        }
    }

    pub fn reject_next_read(&self) {
        self.store.lock().unwrap().reject_next = true;
    }

    pub fn write_count(&self) -> u64 {
        self.store.lock().unwrap().revision
    }

    pub fn document(&self) -> String {
        let data = self.store.lock().unwrap();
        String::from_utf8(data.document.as_ref().unwrap().to_vec()).unwrap()
    }
}

impl Drop for WebDavFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

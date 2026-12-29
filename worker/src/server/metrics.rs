//! `GET /metrics` in the Prometheus text format: the compiled code cache's size and removals.
//! It has its own bounded connection budget and never enters admission. The families are
//! those of runtime metric catalogue revision 1.2 (`docs/contracts/runtime-metrics/v1.2`).
use super::{Deadlines, Gauge, Shared, http, not_found, unreadable};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;

const CONTENT_TYPE: &str = "text/plain; version=0.0.4";

pub(super) fn accept(listener: TcpListener, shared: Arc<Shared>) {
    let connections = Gauge::new(4);
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut stream) = stream else { continue };
        let Some(permit) = connections.acquire() else {
            let _ = http::respond_now(&mut stream, 503, b"{}");
            continue;
        };
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("metrics-connection".into())
            .spawn(move || {
                let _permit = permit;
                serve(&shared, &mut stream);
            });
    }
}

fn serve(shared: &Shared, stream: &mut TcpStream) {
    let deadlines = Deadlines::CONTROL;
    let head = match http::read_head(stream, deadlines) {
        Ok(head) => head,
        Err(error) => return unreadable(stream, error, deadlines),
    };
    if head.method != "GET" || head.path != "/metrics" {
        return not_found(stream, deadlines);
    }
    let body = format!(
        "# TYPE code_cache_size_bytes gauge\n\
         code_cache_size_bytes{{runtime_mode=\"wasm\"}} {}\n\
         # TYPE code_cache_removals_total counter\n\
         code_cache_removals_total{{runtime_mode=\"wasm\"}} {}\n",
        shared.cache_bytes.load(Ordering::Acquire),
        shared.cache_removals.load(Ordering::Acquire),
    );
    let _ = http::respond_as(
        stream,
        200,
        CONTENT_TYPE,
        body.as_bytes(),
        deadlines.response,
    );
}

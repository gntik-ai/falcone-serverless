//! Probe traffic has its own bounded connection budget and never enters admission.
use super::{Deadlines, Gauge, Shared, http, not_found, unreadable};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(super) fn accept(listener: TcpListener, shared: Arc<Shared>) {
    let connections = Gauge::new(16);
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut stream) = stream else { continue };
        let Some(permit) = connections.acquire() else {
            let _ = http::respond(&mut stream, 503, b"{}", Deadlines::CONTROL.response);
            continue;
        };
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("probe-connection".into())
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
    let Some(probe) = &shared.config.probe else {
        return;
    };
    if head.method != "GET" {
        return not_found(stream, deadlines);
    }
    let ready = if head.path == "/livez" {
        true
    } else if head.path == probe.readiness_path || head.path == probe.startup_path {
        shared
            .identity
            .as_ref()
            .is_some_and(|identity| identity.ready())
            && shared.platform.ready()
            // Only readiness waits for preparation: startup must not restart the pod for it.
            && (head.path != probe.readiness_path || shared.warmup.over())
    } else {
        return not_found(stream, deadlines);
    };
    let status = if ready { 200 } else { 503 };
    let _ = http::respond(stream, status, b"{}", deadlines.response);
}

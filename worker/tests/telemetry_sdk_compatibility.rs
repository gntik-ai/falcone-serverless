//! SDK inputs only; no worker instrumentation or external exporter.
use opentelemetry::trace::{Span, Tracer, TracerProvider};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SdkTracerProvider, SpanData, SpanExporter};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
struct MemoryExporter(Arc<Mutex<Vec<SpanData>>>);

impl SpanExporter for MemoryExporter {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        self.0.lock().unwrap().extend(batch);
        Ok(())
    }
}

#[test]
fn pinned_sdk_exports_and_flushes_in_memory() {
    let exporter = MemoryExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let tracer = provider.tracer("sdk-compatibility");
    let mut span = tracer.start("compatibility");
    span.end();
    provider.force_flush().unwrap();
    let spans = exporter.0.lock().unwrap();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].name, "compatibility");
    assert!(spans[0].span_context.is_valid());
    drop(spans);
    provider.shutdown().unwrap();
}

#[test]
fn dispatch_context_inputs_support_administrator_restart_policy() {
    use opentelemetry::Context;
    use opentelemetry::propagation::TextMapPropagator;
    use opentelemetry::trace::TraceContextExt;
    use opentelemetry_sdk::propagation::TraceContextPropagator;
    use std::collections::HashMap;

    let exporter = MemoryExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let tracer = provider.tracer("dispatch-input-compatibility");
    for (parent, valid) in [
        (None, false),
        (Some("malformed"), false),
        (
            Some("00-00000000000000000000000000000000-2222222222222222-01"),
            false,
        ),
        (
            Some("00-11111111111111111111111111111111-2222222222222222-01"),
            true,
        ),
    ] {
        let mut headers = HashMap::new();
        if let Some(parent) = parent {
            headers.insert("traceparent".to_owned(), parent.to_owned());
        }
        headers.insert("tracestate".to_owned(), "falcone=trusted".to_owned());
        // #132 must supply these inputs only from authenticated dispatch.
        let extracted =
            TraceContextPropagator::new().extract_with_context(&Context::new(), &headers);
        assert_eq!(extracted.span().span_context().is_valid(), valid);
        let context = if valid { extracted } else { Context::new() };
        let mut span = tracer.start_with_context("dispatch", &context);
        span.end();
        provider.force_flush().unwrap();
        let spans = exporter.0.lock().unwrap();
        let span = spans.last().unwrap();
        assert!(span.links.links.is_empty());
        assert_eq!(
            span.parent_span_id != opentelemetry::trace::SpanId::INVALID,
            valid
        );
        if valid {
            assert_eq!(
                span.span_context.trace_id().to_string(),
                "11111111111111111111111111111111"
            );
        } else {
            assert!(span.span_context.trace_state().header().is_empty());
        }
    }
    provider.shutdown().unwrap();
}

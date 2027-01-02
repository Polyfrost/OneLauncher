use std::panic;
use std::sync::Arc;
use std::time::Duration;

use reqwest::{Client, Proxy};
use sentry::protocol::{Breadcrumb, Context, Event};
use sentry::transports::ReqwestHttpTransportOptions;
use sentry::{ClientInitGuard, ClientOptions, Transport, TransportFactory, TransportOptions};

use oneclient_common::constants::SENTRY_DSN;

const PANIC_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const TRACING_FIELDS_CONTEXT: &str = "Rust Tracing Fields";

const ENVIRONMENT: &str = if cfg!(debug_assertions) {
    "development"
} else {
    "production"
};

/// `before_send` hook drops events whose log call set `sentry = false`
///
/// ```ignore
/// tracing::error!(sentry = false, "handled MSA failure, don't report as a crash");
/// ```
fn drop_opted_out_events(event: Event<'static>) -> Option<Event<'static>> {
    let opted_out = matches!(
        event.contexts.get(TRACING_FIELDS_CONTEXT),
        Some(Context::Other(fields))
            if fields.get("sentry").and_then(serde_json::Value::as_bool) == Some(false)
    );

    if opted_out { None } else { Some(event) }
}

fn drop_opted_out_breadcrumbs(breadcrumb: Breadcrumb) -> Option<Breadcrumb> {
    let opted_out = breadcrumb
        .data
        .get("sentry")
        .and_then(serde_json::Value::as_bool)
        == Some(false);

    if opted_out { None } else { Some(breadcrumb) }
}

/// Sentry only applies its proxy options to a client it builds itself, so they are set here.
fn transport_client(options: &TransportOptions) -> reqwest::Result<Client> {
    let mut builder = oneclient_net::with_tls(Client::builder(), false);
    if let Some(url) = &options.http_proxy
        && let Ok(proxy) = Proxy::http(url.as_ref())
    {
        builder = builder.proxy(proxy);
    }
    if let Some(url) = &options.https_proxy
        && let Ok(proxy) = Proxy::https(url.as_ref())
    {
        builder = builder.proxy(proxy);
    }
    builder.build()
}

struct ReportTransport;

impl TransportFactory for ReportTransport {
    fn create_transport_with_options(&self, options: TransportOptions) -> Arc<dyn Transport> {
        // `SSL_VERIFY=false` has no effect on a preconfigured TLS backend.
        let client = (!options.accept_invalid_certs).then(|| transport_client(&options));
        let transport = ReqwestHttpTransportOptions::from(options);
        Arc::new(match client {
            Some(Ok(client)) => transport.with_client(client).build(),
            Some(Err(error)) => {
                tracing::warn!(%error, "could not build the crash report client, using sentry's own");
                transport.build()
            }
            None => transport.build(),
        })
    }
}

pub fn init(enabled: bool) -> Option<ClientInitGuard> {
    if oneclient_common::consent::declined() {
        tracing::debug!("crash reporting disabled: terms and privacy policy declined");
        return None;
    }

    if !enabled {
        tracing::debug!("crash reporting disabled by settings");
        return None;
    }

    if cfg!(debug_assertions) && option_env!("ONECLIENT_SENTRY_DSN").is_none() {
        tracing::debug!("crash reporting skipped: debug build without an explicit DSN");
        return None;
    }

    oneclient_net::install_crypto_provider();
    let guard = sentry::init((
        SENTRY_DSN,
        ClientOptions::new()
            .release(format!("oneclient@{}", env!("CARGO_PKG_VERSION")))
            .environment(ENVIRONMENT)
            .attach_stacktrace(true)
            .send_default_pii(false)
            .before_send(drop_opted_out_events)
            .before_breadcrumb(drop_opted_out_breadcrumbs)
            .transport(ReportTransport),
    ));

    if !guard.is_enabled() {
        tracing::warn!("sentry client failed to start; crash reports will not be sent");
        return None;
    }

    install_panic_flush();

    tracing::info!(environment = ENVIRONMENT, "crash reporting enabled");
    Some(guard)
}

fn install_panic_flush() {
    let capture = panic::take_hook();

    panic::set_hook(Box::new(move |info| {
        capture(info);

        if let Some(client) = sentry::Hub::current().client() {
            client.flush(Some(PANIC_FLUSH_TIMEOUT));
        }
    }));
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn reports_go_through_the_configured_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let options = ClientOptions::new()
            .dsn("http://key@sentry.invalid/1")
            .http_proxy(proxy);
        let options = TransportOptions::try_from_client_options(&options).unwrap();
        let transport = ReportTransport.create_transport_with_options(options);

        transport.send_envelope(Event::new().into());

        let accepted = tokio::time::timeout(Duration::from_secs(10), listener.accept());
        let (mut stream, _) = accepted.await.expect("no request at the proxy").unwrap();
        let mut request = [0; 64];
        let read = stream.read(&mut request).await.unwrap();
        assert!(request[..read].starts_with(b"POST http://sentry.invalid/api/1/envelope/"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await
            .unwrap();
    }
}

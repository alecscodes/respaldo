use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use laravel::view;
use tower::{Layer, Service};

/// A plain Tower layer: sets a per-request nonce for Vite/Inertia tags and the matching header.
#[derive(Clone, Copy)]
pub struct CspLayer;

#[derive(Clone)]
pub struct Csp<S>(S);

impl<S> Layer<S> for CspLayer {
    type Service = Csp<S>;

    fn layer(&self, inner: S) -> Self::Service {
        Csp(inner)
    }
}

impl<S, B, R> Service<http::Request<B>> for Csp<S>
where
    S: Service<http::Request<B>, Response = http::Response<R>>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: http::Request<B>) -> Self::Future {
        let nonce = laravel::str::random(32);
        view::use_csp_nonce(&nonce);
        // Vite's dev server lives on another origin and uses a websocket.
        let dev = if laravel::config().app.debug {
            " http://localhost:5173 ws://localhost:5173"
        } else {
            ""
        };
        let response = self.0.call(request);
        Box::pin(async move {
            let mut response = response.await?;
            let policy = format!(
                "default-src 'none'; script-src 'nonce-{nonce}' 'strict-dynamic'; style-src 'nonce-{nonce}'; \
                 img-src 'self' data:; font-src 'self'; connect-src 'self'{dev}; base-uri 'none'; form-action 'self'; \
                 frame-ancestors 'none'"
            );
            if let Ok(value) = policy.parse() {
                response.headers_mut().insert("content-security-policy", value);
            }
            Ok(response)
        })
    }
}

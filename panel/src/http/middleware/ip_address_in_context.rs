use laravel::context;
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::models::IP_ADDRESS;

/// For the audit log.
#[middleware]
pub async fn keep_ip_address(request: Request, next: Next) -> Response {
    context::add_hidden(IP_ADDRESS, request.ip().to_string());
    next.run(request).await
}

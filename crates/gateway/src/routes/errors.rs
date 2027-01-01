use super::*;

pub(crate) fn anthropic_error_response(
    message: &str,
    error_type: &str,
    status: StatusCode,
) -> Response {
    let error_type = match error_type {
        "server_error" => "api_error",
        other => other,
    };
    let body = serde_json::json!({
        "type": "error",
        "error": {"type": error_type, "message": message}
    });
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return (status, message.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

pub(crate) fn anthropic_bilingual_error_response(
    message: &str,
    message_zh_tw: &str,
    reason: &str,
    error_type: &str,
    status: StatusCode,
) -> Response {
    let error_type = match error_type {
        "server_error" => "api_error",
        other => other,
    };
    let body = serde_json::json!({
        "type": "error",
        "error": {
            "type": error_type,
            "reason": reason,
            "message": message,
            "message_zh_tw": message_zh_tw,
        }
    });
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return (status, message.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

pub(super) fn json_error_response(message: &str, error_type: &str, status: StatusCode) -> Response {
    let body = serde_json::json!({
        "error": {
            "message": message,
            "type": error_type,
            "code": status.as_u16()
        }
    });
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return (status, message.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// Stable reason code when no eligible upstream remains:
/// every candidate is excluded by the launch config, or every eligible
/// upstream failed or is rate-limited.
pub(crate) const NO_ELIGIBLE_UPSTREAM_REASON: &str = "gateway_no_eligible_upstream";

/// Every candidate is out for now, and at least one only by a rate limit.
pub(crate) const ROUTE_BUSY_REASON: &str = "gateway_route_busy";

pub(crate) const NO_ELIGIBLE_UPSTREAM_EN: &str = "No eligible upstream available for this request";
pub(crate) const NO_ELIGIBLE_UPSTREAM_ZH_TW: &str = "此要求沒有可用的上游";
pub(crate) const ALL_UPSTREAMS_FAILED_ZH_TW: &str = "所有上游提供者均失敗或受到限制";

pub(super) fn no_eligible_upstream_response(
    api: ApiFormat,
    message_en: &str,
    message_zh_tw: &str,
    status: StatusCode,
) -> Response {
    // 429: an entry comes back by itself. Everything else is a failure.
    let (reason, kind) = if status == StatusCode::TOO_MANY_REQUESTS {
        (ROUTE_BUSY_REASON, "rate_limit_error")
    } else {
        (NO_ELIGIBLE_UPSTREAM_REASON, "server_error")
    };
    match api {
        ApiFormat::Openai => {
            let body = serde_json::json!({
                "error": {
                    "reason": reason,
                    "message": message_en,
                    "message_zh_tw": message_zh_tw,
                    "type": kind,
                    "code": status.as_u16()
                }
            });
            let bytes = match serde_json::to_vec(&body) {
                Ok(b) => b,
                Err(_) => return (status, message_en.to_string()).into_response(),
            };
            let mut response = Response::new(Body::from(bytes));
            *response.status_mut() = status;
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            response
        }
        ApiFormat::Anthropic => {
            anthropic_bilingual_error_response(message_en, message_zh_tw, reason, kind, status)
        }
    }
}

#[cfg(test)]
mod tests;

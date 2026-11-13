use axum::{
    Json,
    extract::{
        FromRequest, FromRequestParts,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// Every error answer: a stable `code` for the client and a short English `message`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppError {
    Unauthorized,
    InvalidCredentials,
    TotpRequired,
    TooManyAttempts,
    Forbidden,
    /// 403 with a specific code (e.g. `system_category`).
    ForbiddenCode(&'static str),
    BadOrigin,
    NotFound,
    /// 404 with a specific code (e.g. `user_not_found`).
    NotFoundCode(&'static str),
    InvalidInvite,
    Validation(&'static str),
    Conflict(&'static str),
    PayloadTooLarge,
    /// An uploaded file over its size limit (413 `too_large`).
    TooLarge,
    /// An uploaded file whose content is not an accepted type (415 `unsupported_type`).
    UnsupportedType,
    MethodNotAllowed,
    /// An upstream service failed (502 with a specific code, e.g. `fx_unavailable`).
    BadGateway(&'static str),
    ServerBusy,
    Internal,
}

/// `Json` whose rejections are `{code, message}` (serde's text would echo the input).
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(AppError))]
pub struct ApiJson<T>(pub T);

/// `Path` whose rejections are `{code, message}`.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(AppError))]
pub struct ApiPath<T>(pub T);

/// `Query` whose rejections are `{code, message}`.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(AppError))]
pub struct ApiQuery<T>(pub T);

impl From<QueryRejection> for AppError {
    fn from(_: QueryRejection) -> Self {
        AppError::Validation("bad_request")
    }
}

impl From<JsonRejection> for AppError {
    fn from(r: JsonRejection) -> Self {
        if r.status() == StatusCode::PAYLOAD_TOO_LARGE {
            AppError::PayloadTooLarge
        } else {
            AppError::Validation("bad_request")
        }
    }
}

impl From<PathRejection> for AppError {
    fn from(_: PathRejection) -> Self {
        AppError::Validation("bad_request")
    }
}

impl AppError {
    fn parts(&self) -> (StatusCode, &'static str, &'static str) {
        use AppError::*;
        match self {
            Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized", "Not signed in"),
            InvalidCredentials => (
                StatusCode::UNAUTHORIZED,
                "invalid_credentials",
                "Wrong email, password or code",
            ),
            TotpRequired => (
                StatusCode::UNAUTHORIZED,
                "totp_required",
                "Two-factor code required",
            ),
            TooManyAttempts => (
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_attempts",
                "Too many attempts, try again later",
            ),
            Forbidden => (StatusCode::FORBIDDEN, "forbidden", "Not allowed"),
            ForbiddenCode(c) => (StatusCode::FORBIDDEN, c, "Not allowed"),
            BadOrigin => (
                StatusCode::FORBIDDEN,
                "bad_origin",
                "Cross-site request refused",
            ),
            NotFound => (StatusCode::NOT_FOUND, "not_found", "Not found"),
            NotFoundCode(c) => (StatusCode::NOT_FOUND, c, "Not found"),
            InvalidInvite => (
                StatusCode::BAD_REQUEST,
                "invalid_invite",
                "Invite is invalid, used or expired",
            ),
            Validation(c) => (StatusCode::BAD_REQUEST, c, "Invalid input"),
            Conflict(c) => (StatusCode::CONFLICT, c, "Conflicts with existing data"),
            PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Request too large",
            ),
            TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "too_large", "File too large"),
            UnsupportedType => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_type",
                "Unsupported file type",
            ),
            MethodNotAllowed => (
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Method not allowed",
            ),
            BadGateway(c) => (StatusCode::BAD_GATEWAY, c, "Upstream service unavailable"),
            ServerBusy => (
                StatusCode::SERVICE_UNAVAILABLE,
                "server_busy",
                "Server busy, try again in a moment",
            ),
            Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal error",
            ),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.parts();
        (status, Json(ErrorBody { code, message })).into_response()
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        // DB error messages can echo row values (emails); log only the SQLSTATE.
        match &e {
            sqlx::Error::Database(d) => {
                let mapped = from_sqlstate(d.code().as_deref());
                // 42501 reaching here means a handler check or GRANT is missing: loud.
                if matches!(mapped, AppError::Internal | AppError::Forbidden) {
                    tracing::error!(sqlstate = ?d.code(), "database error");
                } else {
                    tracing::info!(sqlstate = ?d.code(), "database error");
                }
                mapped
            }
            other => {
                tracing::error!(error = %other, "sqlx error");
                AppError::Internal
            }
        }
    }
}

/// Integrity refusals become 409 / 403; handlers that know better map before this.
fn from_sqlstate(code: Option<&str>) -> AppError {
    match code {
        Some("23505") => AppError::Conflict("conflict"),
        Some("23503") => AppError::Conflict("in_use"),
        Some("23514") => AppError::Conflict("integrity"),
        Some("42501") => AppError::Forbidden,
        // NUL in text: handlers validate it; this is the safety net.
        Some("22021") => AppError::Validation("bad_request"),
        _ => AppError::Internal,
    }
}

impl From<vault::VaultError> for AppError {
    fn from(e: vault::VaultError) -> Self {
        tracing::error!(error = %e, "vault error");
        AppError::Internal
    }
}

impl From<auth::AuthError> for AppError {
    fn from(e: auth::AuthError) -> Self {
        use auth::AuthError::*;
        match e {
            PasswordTooShort => AppError::Validation("password_too_short"),
            PasswordTooLong => AppError::Validation("password_too_long"),
            PasswordTooWeak => AppError::Validation("password_too_weak"),
            // PepperTooShort is caught at startup (state.rs); here it is only a server fault.
            Hash | Rng | Totp | PepperTooShort => {
                tracing::error!(error = %e, "auth error");
                AppError::Internal
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn body_is_code_and_message_only() {
        use http_body_util::BodyExt;
        let res = AppError::Validation("password_too_short").into_response();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let b = res.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(
            v,
            json!({"code": "password_too_short", "message": "Invalid input"})
        );
    }

    #[test]
    fn db_errors_map_by_sqlstate() {
        for (code, want) in [
            (Some("23505"), AppError::Conflict("conflict")),
            (Some("23503"), AppError::Conflict("in_use")),
            (Some("23514"), AppError::Conflict("integrity")),
            (Some("42501"), AppError::Forbidden),
            (Some("22021"), AppError::Validation("bad_request")),
            (Some("40001"), AppError::Internal),
            (None, AppError::Internal),
        ] {
            assert_eq!(from_sqlstate(code), want, "{code:?}");
        }
        let (s, c, m) = AppError::Conflict("in_use").parts();
        assert_eq!((s, c), (StatusCode::CONFLICT, "in_use"));
        assert!(!m.contains("exists"), "message fits every conflict code");
    }

    #[test]
    fn auth_errors_map() {
        assert_eq!(
            AppError::from(auth::AuthError::PasswordTooLong),
            AppError::Validation("password_too_long")
        );
        assert_eq!(
            AppError::from(auth::AuthError::PepperTooShort),
            AppError::Internal
        );
    }
}

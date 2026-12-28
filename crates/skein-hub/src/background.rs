//! A person's own background picture (`/api/v1/me/background`).
//!
//! It belongs to the account, so it follows the person to every device, and nobody else can read it.
//! It is kept in the encrypted database and is therefore part of every backup.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{rejection::BytesRejection, DefaultBodyLimit, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use skein_core::types::UserSummary;

use crate::auth_routes::authenticate_session_cookie;
use crate::guest::{api_err, ApiErr};
use crate::server::{err_500, HubState};

/// The web interface makes pictures smaller before it sends them, so this is plenty.
const MAX_BYTES: usize = 3 * 1024 * 1024;

pub fn background_router() -> Router<Arc<HubState>> {
    Router::new().route(
        "/api/v1/me/background",
        get(read)
            .put(save)
            .delete(remove)
            .layer(DefaultBodyLimit::max(MAX_BYTES)),
    )
}

/// What the bytes really are. The name and type a browser sends are only claims, and an SVG can hold scripts.
fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', ..] => Some("image/png"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

fn person(state: &HubState, headers: &HeaderMap, method: &Method) -> Result<UserSummary, ApiErr> {
    let Some((user, _)) = authenticate_session_cookie(state, headers, method, false)? else {
        return Err(api_err(StatusCode::UNAUTHORIZED, "ERR:AUTH_REQUIRED", "sign in required"));
    };
    if user.role == "backup" {
        return Err(api_err(StatusCode::FORBIDDEN, "ERR:FORBIDDEN", "the backup sign-in has no account of its own"));
    }
    Ok(user)
}

fn changed(state: &HubState, user: &UserSummary) -> Result<Json<Value>, ApiErr> {
    let user = state.db.get_user_summary(&user.id).map_err(err_500)?;
    Ok(Json(json!({ "user": user })))
}

async fn read(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<Response, ApiErr> {
    let user = person(&state, &headers, &Method::GET)?;
    let Some((kind, picture)) = state.db.get_user_background(&user.id).map_err(err_500)? else {
        return Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "no picture chosen"));
    };
    Ok((
        [
            (header::CONTENT_TYPE, kind.as_str()),
            // The address carries a version, so the browser may keep the picture. No shared cache may.
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
            (header::VARY, "Cookie"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
            // Other sites, also on a neighboring name, cannot show it with this person's cookie.
            (header::HeaderName::from_static("cross-origin-resource-policy"), "same-origin"),
        ],
        picture,
    )
        .into_response())
}

async fn save(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiErr> {
    let user = person(&state, &headers, &Method::PUT)?;
    let body = body.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => api_err(e.status(), "ERR:TOO_LARGE", "the picture is larger than 3 MB"),
        other => api_err(other, "ERR:BAD_REQUEST", e.body_text()),
    })?;
    let Some(kind) = picture_type(&body) else {
        return Err(api_err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "ERR:NOT_A_PICTURE",
            "only JPEG, PNG and WebP pictures work here",
        ));
    };
    state.db.set_user_background(&user.id, kind, &body).map_err(err_500)?;
    changed(&state, &user)
}

async fn remove(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<Json<Value>, ApiErr> {
    let user = person(&state, &headers, &Method::DELETE)?;
    state.db.delete_user_background(&user.id).map_err(err_500)?;
    changed(&state, &user)
}

#[cfg(test)]
mod tests {
    use super::picture_type;

    #[test]
    fn only_pictures_count_as_pictures() {
        assert_eq!(picture_type(b"\xFF\xD8\xFF\xE0rest"), Some("image/jpeg"));
        assert_eq!(picture_type(b"\x89PNG\r\n\x1A\nrest"), Some("image/png"));
        assert_eq!(picture_type(b"RIFF\x10\0\0\0WEBPVP8 "), Some("image/webp"));
        for other in [&b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..], b"GIF89a", b"RIFF\x10\0\0\0WAVE", b"<html>", b"\xFF\xD8", b""] {
            assert_eq!(picture_type(other), None);
        }
    }
}

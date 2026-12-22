//! 认证与会话：argon2 口令哈希 + tower-sessions 会话。
//!
//! 首次使用（库中无口令哈希）时须先设置口令；此后所有管理 API 需有效会话。
//! 口令哈希存 SQLite `auth` 表；会话经加密 cookie 承载（tower-sessions 默认
//! 内存存储，重启后需重新登录，属可接受取舍）。

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tower_sessions::Session;

use crate::db;
use crate::web::SharedState;

/// 会话中标记已登录的键。
pub const SESSION_AUTH_KEY: &str = "authenticated";

/// 管理员口令最小长度（字符数）。
pub const MIN_PASSWORD_LEN: usize = 6;

/// 校验新口令是否满足规则（首次设置与 `reset-password` 子命令共用）。
pub fn validate_password(password: &str) -> Result<(), &'static str> {
    if password.trim().is_empty() {
        return Err("口令不能为空");
    }
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err("口令至少 6 位");
    }
    Ok(())
}

/// 哈希口令（argon2id，随机盐）。
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("口令哈希失败：{e}"))
}

/// 校验口令与哈希是否匹配。
pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
        .unwrap_or(false)
}

/// 认证状态视图。
#[derive(serde::Serialize)]
pub struct AuthStatus {
    /// 是否已设置管理员口令（false = 首次使用，需先设置口令）。
    pub password_set: bool,
    /// 当前请求是否已登录。
    pub authenticated: bool,
}

/// GET /api/auth/status：前端据此决定进入「设置口令」还是「登录」页。
pub async fn status(State(state): State<SharedState>, session: Session) -> Json<AuthStatus> {
    let password_set = db::auth::get_password_hash(&state.db)
        .await
        .map(|h| h.is_some())
        .unwrap_or(false);
    let authenticated = session
        .get::<bool>(SESSION_AUTH_KEY)
        .await
        .unwrap_or(None)
        .unwrap_or(false);
    Json(AuthStatus {
        password_set,
        authenticated,
    })
}

#[derive(Deserialize)]
pub struct SetPasswordPayload {
    pub password: String,
}

/// POST /api/auth/setup：首次设置管理员口令（已有口令时拒绝）。
pub async fn setup(
    State(state): State<SharedState>,
    Json(payload): Json<SetPasswordPayload>,
) -> Response {
    if let Err(msg) = validate_password(&payload.password) {
        return error_response(StatusCode::BAD_REQUEST, msg);
    }
    if db::auth::get_password_hash(&state.db)
        .await
        .map(|h| h.is_some())
        .unwrap_or(false)
    {
        return error_response(StatusCode::CONFLICT, "管理员口令已设置，请直接登录");
    }
    let hash = match hash_password(&payload.password) {
        Ok(h) => h,
        Err(e) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if let Err(e) = db::auth::set_password_hash(&state.db, &hash).await {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    tracing::info!("管理员口令已首次设置");
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

#[derive(Deserialize)]
pub struct LoginPayload {
    pub password: String,
}

/// POST /api/auth/login：校验口令并建立会话。
pub async fn login(
    State(state): State<SharedState>,
    session: Session,
    Json(payload): Json<LoginPayload>,
) -> Response {
    let stored = match db::auth::get_password_hash(&state.db).await {
        Ok(Some(hash)) => hash,
        Ok(None) => return error_response(StatusCode::CONFLICT, "尚未设置管理员口令"),
        Err(e) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if !verify_password(&payload.password, &stored) {
        // 不区分「口令未设置/口令错误」细节，避免探测。
        return error_response(StatusCode::UNAUTHORIZED, "口令错误");
    }
    if let Err(e) = session.insert(SESSION_AUTH_KEY, true).await {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("写入会话失败：{e}"),
        );
    }
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// POST /api/auth/logout：清除会话。
pub async fn logout(session: Session) -> Response {
    if let Err(e) = session.remove::<bool>(SESSION_AUTH_KEY).await {
        tracing::warn!("清除会话失败：{e}");
    }
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}

/// 统一错误响应体：`{"ok": false, "message": "…"}`。
pub fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"ok": false, "message": message}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrip() {
        let hash = hash_password("s3cret-password").expect("哈希应成功");
        assert!(hash.starts_with("$argon2"), "应为 argon2 哈希：{hash}");
        assert!(verify_password("s3cret-password", &hash));
        assert!(!verify_password("wrong", &hash));
        // 哈希中不保留明文。
        assert!(!hash.contains("s3cret-password"));
    }

    #[test]
    fn hash_is_salted_per_call() {
        let a = hash_password("same").unwrap();
        let b = hash_password("same").unwrap();
        assert_ne!(a, b, "同口令两次哈希应有不同盐");
    }

    #[test]
    fn password_policy() {
        assert_eq!(validate_password(""), Err("口令不能为空"), "空口令应被拒绝");
        assert_eq!(
            validate_password("   "),
            Err("口令不能为空"),
            "纯空白口令应按空口令处理"
        );
        assert_eq!(
            validate_password("12345"),
            Err("口令至少 6 位"),
            "5 位口令应被拒绝"
        );
        assert_eq!(
            validate_password("两字"),
            Err("口令至少 6 位"),
            "长度应按字符数而非字节数计算"
        );
        assert!(validate_password("123456").is_ok(), "6 位口令应通过");
        assert!(validate_password("六个中文字").is_err(), "5 个汉字应被拒绝");
        assert!(validate_password("口令最少六位").is_ok(), "6 个汉字应通过");
    }
}

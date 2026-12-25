//! MCP 访问令牌：来源解析（环境变量 > 配置文件 > 数据库设置）、生成、脱敏与常量时间比较。
//!
//! 令牌明文只在生成接口响应中出现一次；展示、日志与错误消息一律经 [`masked`] 脱敏。

use crate::models::mask_token;

/// 数据库 `settings` 表中的 MCP 令牌键。
pub const SETTINGS_KEY: &str = "mcp_token";

/// 令牌来源（按优先级从高到低）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    Env,
    Config,
    Settings,
    None,
}

impl TokenSource {
    /// 对外展示的来源标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Config => "config",
            Self::Settings => "settings",
            Self::None => "none",
        }
    }
}

/// 生效令牌与来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveToken {
    pub token: String,
    pub source: TokenSource,
}

/// 解析生效令牌（纯函数，便于单测）：空白值视为未设置；优先级 env > config > settings。
pub fn resolve_token(
    env: Option<&str>,
    config: Option<&str>,
    settings: Option<&str>,
) -> Option<EffectiveToken> {
    let pick = |value: Option<&str>, source: TokenSource| {
        value
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| EffectiveToken {
                token: s.to_string(),
                source,
            })
    };
    pick(env, TokenSource::Env)
        .or_else(|| pick(config, TokenSource::Config))
        .or_else(|| pick(settings, TokenSource::Settings))
}

/// 生成新的 MCP 访问令牌：`mgt_` + 64 位十六进制（两组 UUID v4 随机位，约 244 位熵）。
pub fn generate_token() -> String {
    format!(
        "mgt_{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// 脱敏展示（沿用平台令牌的 `****` + 末 4 位规则）。
pub fn masked(token: &str) -> String {
    mask_token(token)
}

/// 常量时间比较：长度不同直接 false；等长时逐字节异或累积后统一判断。
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 校验候选令牌是否与生效令牌匹配；未配置生效令牌时恒为 false。
pub fn verify_bearer(effective: Option<&EffectiveToken>, candidate: &str) -> bool {
    match effective {
        Some(t) => constant_time_eq(&t.token, candidate),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prefers_env_then_config_then_settings() {
        let all = resolve_token(Some("env-tk"), Some("cfg-tk"), Some("db-tk")).unwrap();
        assert_eq!(all.token, "env-tk");
        assert_eq!(all.source, TokenSource::Env);

        let cfg = resolve_token(None, Some("cfg-tk"), Some("db-tk")).unwrap();
        assert_eq!(cfg.token, "cfg-tk");
        assert_eq!(cfg.source, TokenSource::Config);

        let db = resolve_token(None, None, Some("db-tk")).unwrap();
        assert_eq!(db.token, "db-tk");
        assert_eq!(db.source, TokenSource::Settings);

        assert!(resolve_token(None, None, None).is_none());
    }

    #[test]
    fn resolve_ignores_blank_values() {
        let db = resolve_token(Some("  "), Some(""), Some("db-tk")).unwrap();
        assert_eq!(db.source, TokenSource::Settings);
        assert!(resolve_token(Some("\t"), Some(" "), Some("")).is_none());
    }

    #[test]
    fn source_labels_match_protocol() {
        assert_eq!(TokenSource::Env.as_str(), "env");
        assert_eq!(TokenSource::Config.as_str(), "config");
        assert_eq!(TokenSource::Settings.as_str(), "settings");
        assert_eq!(TokenSource::None.as_str(), "none");
    }

    #[test]
    fn generate_token_format_and_uniqueness() {
        let a = generate_token();
        let b = generate_token();
        assert!(a.starts_with("mgt_"), "应带 mgt_ 前缀：{a}");
        assert_eq!(a.len(), 4 + 64, "应为前缀 + 64 位 hex");
        assert!(
            a[4..].chars().all(|c| c.is_ascii_hexdigit()),
            "主体应为十六进制：{a}"
        );
        assert_ne!(a, b, "两次生成应不同");
    }

    #[test]
    fn masked_hides_everything_but_tail() {
        assert_eq!(masked("mgt_abcdef1234"), "****1234");
        assert_eq!(masked("abc"), "***");
        assert_eq!(masked(""), "");
    }

    #[test]
    fn constant_time_eq_compares_content_and_length() {
        assert!(constant_time_eq("mgt_same", "mgt_same"));
        assert!(!constant_time_eq("mgt_same", "mgt_samf"));
        assert!(!constant_time_eq("short", "longer"));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn verify_bearer_requires_configured_token() {
        let effective = EffectiveToken {
            token: "mgt_secret".into(),
            source: TokenSource::Settings,
        };
        assert!(verify_bearer(Some(&effective), "mgt_secret"));
        assert!(!verify_bearer(Some(&effective), "mgt_wrong"));
        assert!(!verify_bearer(None, "mgt_secret"));
        assert!(!verify_bearer(None, ""));
    }
}

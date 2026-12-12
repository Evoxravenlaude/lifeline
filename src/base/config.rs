//! Port of `lifeline-ts/src/core/config.ts`. Same variables, same defaults, same `??` (empty stays empty) versus
//! `||` (empty takes the default) behaviour. `.env` in the working directory is read first, like `dotenv/config`.

use std::sync::LazyLock;

#[derive(Debug, Clone)]
pub struct Config {
    pub telegram_token: String,
    pub allowed_user_ids: Vec<i64>,
    /// How many people the circle holds. Anyone with the link joins until it's full.
    pub max_users: i64,
    pub database_url: String,
    pub anthropic_key: String,
    pub model: String,
    pub gemini_key: String,
    pub gemini_model: String,
    /// "" | "anthropic" | "gemini" | "openai"
    pub model_provider: String,
    pub openai_compat_key: String,
    pub openai_compat_base_url: String,
    pub openai_compat_model: String,
    /// Used when the main model is rate-limited (Groq only). Empty string turns it off.
    pub openai_compat_fallback_model: String,
    pub openai_compat_fast_model: String,
    pub gemini_fast_model: String,
    pub anthropic_smart_model: String,
    pub port: u16,
    pub public_url: String,
    pub web_url: String,
    pub imessage_address: String,
    pub web_origins: Vec<String>,
    pub session_secret: String,
    pub twilio_sid: String,
    pub twilio_token: String,
    pub twilio_from: String,
    /// "" | "twilio" | "httpsms" | "textbee"
    pub sms_provider: String,
    pub sms_gateway_key: String,
    pub sms_gateway_from: String,
    pub sms_webhook_secret: String,
    pub sms_number: String,
    pub sms_default_country: String,
    pub groq_stt_model: String,
    pub tts_model: String,
    pub tts_fallback_model: String,
    pub tts_voice: String,
    pub groq_vision_model: String,
    pub groq_search_model: String,
    pub openai_search_model: String,
    pub cf_account_id: String,
    pub cf_api_token: String,
    pub cf_image_model: String,
    pub gemini_image_model: String,
    pub enable_pollinations: bool,
    pub resend_key: String,
    pub resend_webhook_secret: String,
    pub inbound_email: String,
    /// "apple-script" | "private-api"
    pub bluebubbles_method: String,
    /// "" | "bluebubbles" | "sendblue"
    pub imessage_provider: String,
    pub bluebubbles_url: String,
    pub bluebubbles_password: String,
    pub sendblue_key: String,
    pub sendblue_secret: String,
    pub webhook_secret: String,
    pub default_tz: String,
    pub quiet_hours: (i64, i64),
    pub max_pushes_per_day: f64,
    pub digest_hour: f64,
    pub hackathon_radar_key: String,
    pub enable_devpost: bool,
    pub enable_superteam: bool,
    pub enable_polymarket_shadow: bool,
    pub enable_pumpfun_shadow: bool,
    pub pumpportal_key: String,
    pub daily_model_budget_usd: f64,
    pub openai_key: String,
    pub stt_model: String,
    pub smtp_url: String,
    pub email_from: String,
    pub enable_ethglobal: bool,
    pub enable_hackclub: bool,
    pub enable_colosseum: bool,
    pub flutterwave_key: String,
    pub flutterwave_base: String,
    pub github_token: String,
    pub calendarific_key: String,
    pub google_client_id: String,
    pub apple_client_id: String,
    pub apple_redirect_uri: String,
    pub vapid_public_key: String,
    pub vapid_private_key: String,
    pub vapid_subject: String,
}

static CONFIG: LazyLock<Config> = LazyLock::new(Config::from_env);

/// The process-wide config (`config` in TypeScript).
pub fn config() -> &'static Config {
    &CONFIG
}

/// `process.env.K` (None when unset).
pub fn env_opt(k: &str) -> Option<String> {
    std::env::var(k).ok()
}
/// `process.env.K ?? d`
fn qq(k: &str, d: &str) -> String {
    env_opt(k).unwrap_or_else(|| d.to_string())
}
/// `process.env.K || d`
fn or(k: &str, d: &str) -> String {
    env_opt(k).filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string())
}
fn bool_env(k: &str, d: bool) -> bool {
    match env_opt(k) {
        None => d,
        Some(v) if v.is_empty() => d,
        Some(v) => ["1", "true", "yes", "on"].contains(&v.to_lowercase().as_str()),
    }
}
fn strip_slash(s: String) -> String {
    s.strip_suffix('/').map(str::to_string).unwrap_or(s)
}
fn parse_quiet(v: Option<String>) -> (i64, i64) {
    let v = v.unwrap_or_else(|| "22-07".into());
    let re = crate::js_re!(r"^(\d{1,2})-(\d{1,2})$");
    match re.exec(&v) {
        Some(m) => (m.str(1).parse().unwrap_or(22), m.str(2).parse().unwrap_or(7)),
        None => (22, 7),
    }
}
fn no_quotes(s: String) -> String {
    s.chars().filter(|c| !matches!(c, '"' | '\'') && !c.is_whitespace()).collect()
}

/// Reads `.env` (if present) into the environment without overriding variables already set, like `dotenv/config`.
pub fn load_dotenv() {
    let path = env_opt("DOTENV_CONFIG_PATH").unwrap_or_else(|| ".env".into());
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        let mut v = v.trim().to_string();
        if (v.starts_with('"') && v.ends_with('"') && v.len() >= 2) || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2) {
            let quoted_double = v.starts_with('"');
            v = v[1..v.len() - 1].to_string();
            if quoted_double {
                v = v.replace("\\n", "\n");
            }
        } else if let Some(i) = v.find(" #") {
            v = v[..i].trim_end().to_string();
        }
        if std::env::var_os(k).is_none() {
            // SAFETY: called once at startup before any other thread reads the environment.
            unsafe { std::env::set_var(k, v) };
        }
    }
}

impl Config {
    pub fn from_env() -> Config {
        use crate::js::js_number;
        Config {
            telegram_token: qq("TELEGRAM_BOT_TOKEN", ""),
            allowed_user_ids: qq("ALLOWED_USER_IDS", "")
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| js_number(s) as i64)
                .collect(),
            max_users: js_number(&or("MAX_USERS", "55")) as i64,
            database_url: qq("DATABASE_URL", ""),
            anthropic_key: qq("ANTHROPIC_API_KEY", ""),
            model: qq("MODEL", "claude-haiku-4-5"),
            gemini_key: qq("GEMINI_API_KEY", ""),
            gemini_model: or("GEMINI_MODEL", "gemini-flash-latest"),
            model_provider: qq("MODEL_PROVIDER", ""),
            openai_compat_key: qq("OPENAI_COMPAT_API_KEY", ""),
            openai_compat_base_url: strip_slash(qq("OPENAI_COMPAT_BASE_URL", "https://api.groq.com/openai/v1")),
            openai_compat_model: or("OPENAI_COMPAT_MODEL", "openai/gpt-oss-120b"),
            openai_compat_fallback_model: qq("OPENAI_COMPAT_FALLBACK_MODEL", "openai/gpt-oss-20b"),
            openai_compat_fast_model: qq("OPENAI_COMPAT_FAST_MODEL", ""),
            gemini_fast_model: qq("GEMINI_FAST_MODEL", "gemini-flash-lite-latest"),
            anthropic_smart_model: qq("MODEL_SMART", ""),
            port: js_number(&qq("PORT", "3000")) as u16,
            public_url: strip_slash(qq("PUBLIC_URL", "")),
            web_url: strip_slash(qq("WEB_URL", "")),
            imessage_address: qq("IMESSAGE_ADDRESS", ""),
            web_origins: qq("WEB_ORIGINS", "")
                .split(',')
                .map(|s| strip_slash(s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
            session_secret: qq("SESSION_SECRET", ""),
            twilio_sid: qq("TWILIO_ACCOUNT_SID", ""),
            twilio_token: qq("TWILIO_AUTH_TOKEN", ""),
            twilio_from: qq("TWILIO_FROM", ""),
            sms_provider: qq("SMS_PROVIDER", "").to_lowercase(),
            sms_gateway_key: qq("SMS_GATEWAY_API_KEY", ""),
            sms_gateway_from: qq("SMS_GATEWAY_FROM", ""),
            sms_webhook_secret: qq("SMS_WEBHOOK_SECRET", ""),
            sms_number: qq("SMS_NUMBER", ""),
            sms_default_country: qq("SMS_DEFAULT_COUNTRY_CODE", "234").chars().filter(char::is_ascii_digit).collect(),
            groq_stt_model: or("GROQ_STT_MODEL", "whisper-large-v3-turbo"),
            tts_model: or("GEMINI_TTS_MODEL", "gemini-3.8-flash-tts"),
            tts_fallback_model: or("GEMINI_TTS_FALLBACK_MODEL", "gemini-2.5-flash-preview-tts"),
            tts_voice: or("TTS_VOICE", "Sulafat"),
            groq_vision_model: or("GROQ_VISION_MODEL", "meta-llama/llama-4-scout-17b-16e-instruct"),
            groq_search_model: or("GROQ_SEARCH_MODEL", "groq/compound"),
            openai_search_model: or("OPENAI_SEARCH_MODEL", "gpt-4.1-mini"),
            cf_account_id: qq("CLOUDFLARE_ACCOUNT_ID", ""),
            cf_api_token: qq("CLOUDFLARE_API_TOKEN", ""),
            cf_image_model: or("CLOUDFLARE_IMAGE_MODEL", "@cf/black-forest-labs/flux-1-schnell"),
            gemini_image_model: qq("GEMINI_IMAGE_MODEL", ""),
            enable_pollinations: !crate::js_re!(r"^(0|false|no|off)$", "i").test(&qq("ENABLE_POLLINATIONS", "true")),
            resend_key: qq("RESEND_API_KEY", ""),
            resend_webhook_secret: qq("RESEND_WEBHOOK_SECRET", ""),
            inbound_email: qq("INBOUND_EMAIL", ""),
            bluebubbles_method: or("BLUEBUBBLES_METHOD", "apple-script"),
            imessage_provider: qq("IMESSAGE_PROVIDER", ""),
            bluebubbles_url: strip_slash(qq("BLUEBUBBLES_URL", "")),
            bluebubbles_password: qq("BLUEBUBBLES_PASSWORD", ""),
            sendblue_key: qq("SENDBLUE_API_KEY", ""),
            sendblue_secret: qq("SENDBLUE_API_SECRET", ""),
            webhook_secret: qq("WEBHOOK_SECRET", ""),
            default_tz: qq("DEFAULT_TZ", "UTC"),
            quiet_hours: parse_quiet(env_opt("QUIET_HOURS")),
            max_pushes_per_day: js_number(&qq("MAX_PUSHES_PER_DAY", "3")),
            digest_hour: js_number(&qq("DIGEST_HOUR", "7")),
            hackathon_radar_key: qq("HACKATHONRADAR_API_KEY", ""),
            enable_devpost: bool_env("ENABLE_DEVPOST", true),
            enable_superteam: bool_env("ENABLE_SUPERTEAM", true),
            enable_polymarket_shadow: bool_env("ENABLE_POLYMARKET_SHADOW", false),
            enable_pumpfun_shadow: bool_env("ENABLE_PUMPFUN_SHADOW", false),
            pumpportal_key: qq("PUMPPORTAL_API_KEY", ""),
            daily_model_budget_usd: js_number(&qq("DAILY_MODEL_BUDGET_USD", "0.5")),
            openai_key: qq("OPENAI_API_KEY", ""),
            stt_model: qq("STT_MODEL", "gpt-4o-mini-transcribe"),
            smtp_url: qq("SMTP_URL", ""),
            email_from: qq("EMAIL_FROM", ""),
            enable_ethglobal: bool_env("ENABLE_ETHGLOBAL", true),
            enable_hackclub: bool_env("ENABLE_HACKCLUB", false),
            enable_colosseum: bool_env("ENABLE_COLOSSEUM", true),
            flutterwave_key: qq("FLUTTERWAVE_SECRET_KEY", ""),
            flutterwave_base: qq("FLUTTERWAVE_BASE", "https://api.flutterwave.com/v3"),
            github_token: qq("GITHUB_TOKEN", ""),
            calendarific_key: qq("CALENDARIFIC_KEY", "").trim().to_string(),
            google_client_id: qq("GOOGLE_CLIENT_ID", "").trim().to_string(),
            apple_client_id: qq("APPLE_CLIENT_ID", "").trim().to_string(),
            apple_redirect_uri: qq("APPLE_REDIRECT_URI", "").trim().to_string(),
            vapid_public_key: no_quotes(qq("VAPID_PUBLIC_KEY", "")),
            vapid_private_key: no_quotes(qq("VAPID_PRIVATE_KEY", "")),
            vapid_subject: qq("VAPID_SUBJECT", "").trim().to_string(),
        }
    }
}

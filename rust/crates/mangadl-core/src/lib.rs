pub mod config;
pub mod errors;
pub mod models;
pub mod rate_limit;
pub mod security;
pub mod slug;

pub use config::{APP_VERSION, AppPaths, DEFAULT_USER_AGENT, default_settings};
pub use errors::{AppError, ErrorCode};
pub use models::{ChapterInfo, ChapterPages, MangaMetadata};
pub use rate_limit::{AdaptiveHostLimiter, HostPermit, host_port_key, parse_retry_after};
pub use security::{resolve_safe_under, validate_target_url};
pub use slug::{make_chapter_slug, sanitize_filename, slugify_vi};

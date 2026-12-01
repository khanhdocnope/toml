pub mod cookies_cdp;
pub mod discovery;
pub mod extractor;
pub mod pool;

pub use discovery::{BrowserBinary, derive_chrome_ua, find_chromium_binary, is_chromium_installed};
pub use extractor::{CdpBrowserBackend, download_via_browser, order_intercepted_urls};
pub use pool::{CdpPool, VerifyOutcome, open_interactive_verification};

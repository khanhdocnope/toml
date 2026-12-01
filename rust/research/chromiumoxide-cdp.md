# `chromiumoxide` CDP Research (`browser.py` & `pw_extractor.py` → Pure Rust)

Target crate: `chromiumoxide` (`tokio` runtime) + `chromiumoxide_cdp`.

## Critical Semantic Traps & Design
1. **Binary discovery (`chrome` -> `msedge` -> Chromium):** Probe standard Windows Chrome/Edge/Chromium install paths explicitly and pass via `.chrome_executable(path)` (`chromiumoxide` does not auto-discover Edge).
2. **Anti-automation flags:** Call `.disable_default_args()` and pass clean Chrome flags (`--disable-blink-features=AutomationControlled`, `--no-first-run`, `--no-default-browser-check`, `--no-sandbox`) instead of `--enable-automation`; use `HeadlessMode::New` for pool and `.with_head()` for interactive Cloudflare verification.
3. **Interactive profile lock & domain-only cookie clearing:** Use `data/browser_profile/interactive` with fallback to temp `user_data_dir` if locked. Never call `ClearBrowserCookiesParams` on persistent interactive profile (it wipes all domains); iterate `GetAllCookiesParams` and delete only cookies matching the target domain before injecting non-CF saved cookies.
4. **User-Agent & `Sec-CH-UA`:** Do not override UA in `open_interactive_verification`; capture `navigator.userAgent` once challenge clears (double-checked after 1.5s settle) and save to `<domain>.ua.txt`. Use saved UA (or derived Chrome major UA) in headless `CdpPool`.
5. **Resource blocking & image interception:** Scope `Fetch.enable` `RequestPattern` strictly to `ResourceType::Font` and `ResourceType::Media` (never `Image`), answering every `EventRequestPaused` immediately to prevent deadlocks. Enable `Network` and wait for `EventLoadingFinished` (or `content-length`) before `network::GetResponseBodyParams` for images > 50 KB.
6. **Playwright `:has-text()` selectors & `ArrowRight`:** Replace Playwright `:has-text(...)` with JS text-matching helpers; use `input::DispatchKeyEventParams` for `ArrowRight` and `page::NavigateParams` + `DomContentEventFired` (35s timeout) matching `domcontentloaded`.
7. **Always cleanup Chrome processes:** Call `browser.close().await` + `browser.wait().await` / `kill().await` on Windows so no orphaned `chrome.exe` locks `user_data_dir`.

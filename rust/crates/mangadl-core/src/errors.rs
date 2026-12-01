use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    #[serde(rename = "NETWORK")]
    Network,
    #[serde(rename = "HTTP_403")]
    Http403,
    #[serde(rename = "HTTP_404")]
    Http404,
    #[serde(rename = "HTTP_429")]
    Http429,
    #[serde(rename = "HTTP_5XX")]
    Http5xx,
    #[serde(rename = "CLOUDFLARE_CHALLENGE")]
    CloudflareChallenge,
    #[serde(rename = "NO_IMAGES")]
    NoImages,
    #[serde(rename = "LOW_CONFIDENCE")]
    LowConfidence,
    #[serde(rename = "INVALID_IMAGE")]
    InvalidImage,
    #[serde(rename = "DISK_FULL")]
    DiskFull,
    #[serde(rename = "BROWSER_MISSING")]
    BrowserMissing,
    #[serde(rename = "GUI_UNAVAILABLE")]
    GuiUnavailable,
    #[serde(rename = "VERIFICATION_CANCELLED")]
    VerificationCancelled,
    #[serde(rename = "EXPORT_FAILED")]
    ExportFailed,
    #[serde(rename = "CANCELLED")]
    Cancelled,
    #[serde(rename = "INVALID_URL")]
    InvalidUrl,
    #[serde(rename = "PRIVATE_HOST_BLOCKED")]
    PrivateHostBlocked,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "NETWORK",
            Self::Http403 => "HTTP_403",
            Self::Http404 => "HTTP_404",
            Self::Http429 => "HTTP_429",
            Self::Http5xx => "HTTP_5XX",
            Self::CloudflareChallenge => "CLOUDFLARE_CHALLENGE",
            Self::NoImages => "NO_IMAGES",
            Self::LowConfidence => "LOW_CONFIDENCE",
            Self::InvalidImage => "INVALID_IMAGE",
            Self::DiskFull => "DISK_FULL",
            Self::BrowserMissing => "BROWSER_MISSING",
            Self::GuiUnavailable => "GUI_UNAVAILABLE",
            Self::VerificationCancelled => "VERIFICATION_CANCELLED",
            Self::ExportFailed => "EXPORT_FAILED",
            Self::Cancelled => "CANCELLED",
            Self::InvalidUrl => "INVALID_URL",
            Self::PrivateHostBlocked => "PRIVATE_HOST_BLOCKED",
        }
    }

    pub fn catalog(self) -> (&'static str, &'static str, u16) {
        match self {
            Self::Network => (
                "Lỗi kết nối mạng hoặc quá thời gian chờ.",
                "Kiểm tra kết nối Internet, thử lại sau hoặc dùng chế độ trình duyệt.",
                502,
            ),
            Self::Http403 => (
                "Trang nguồn từ chối truy cập (403 Forbidden).",
                "Thêm hoặc cập nhật cookies cho tên miền này trong Cài đặt rồi thử lại.",
                403,
            ),
            Self::Http404 => (
                "Không tìm thấy trang hoặc ảnh (404 Not Found).",
                "Kiểm tra lại URL xem truyện/chapter còn tồn tại trên trang nguồn hay không.",
                404,
            ),
            Self::Http429 => (
                "Gửi quá nhiều yêu cầu tới máy chủ nguồn (429 Too Many Requests).",
                "Giảm số kết nối song song, tăng độ trễ trong Cài đặt và thử lại sau.",
                429,
            ),
            Self::Http5xx => (
                "Máy chủ nguồn đang gặp lỗi nội bộ (5xx).",
                "Trang nguồn có thể đang quá tải, vui lòng thử lại sau ít phút.",
                502,
            ),
            Self::CloudflareChallenge => (
                "Trang web yêu cầu xác minh chống bot (Cloudflare).",
                "Thêm hoặc cập nhật cookies hợp lệ cho tên miền này trong Cài đặt.",
                403,
            ),
            Self::NoImages => (
                "Không tìm thấy ảnh hợp lệ trên trang này.",
                "Thử bấm 'Thử lại chapter' để tải bằng trình duyệt hoặc kiểm tra lại URL.",
                422,
            ),
            Self::LowConfidence => (
                "Độ tin cậy nhận diện nội dung quá thấp.",
                "Kiểm tra xem URL có đúng là trang chapter hoặc trang danh sách truyện không.",
                422,
            ),
            Self::InvalidImage => (
                "Tệp ảnh tải về bị hỏng, cụt hoặc không hợp lệ.",
                "Thử tải lại ảnh lỗi hoặc điều chỉnh ngưỡng lọc ảnh trong Cài đặt.",
                422,
            ),
            Self::DiskFull => (
                "Không đủ dung lượng ổ đĩa trống để lưu tệp.",
                "Giải phóng dung lượng ổ đĩa hoặc đổi thư mục lưu trong Cài đặt.",
                507,
            ),
            Self::BrowserMissing => (
                "Không tìm thấy hoặc không thể khởi chạy trình duyệt Chrome / Edge.",
                "Hãy cài đặt Google Chrome hoặc Microsoft Edge (hoặc thêm cookies thủ công trong Cài đặt) rồi thử lại.",
                503,
            ),
            Self::GuiUnavailable => (
                "Môi trường hiện tại không có giao diện đồ hoạ để mở cửa sổ trình duyệt.",
                "Hãy dán hoặc tải lên file cookies thủ công trong Cài đặt -> Quản lý Cookies.",
                400,
            ),
            Self::VerificationCancelled => (
                "Đã huỷ quá trình xác minh trình duyệt.",
                "Thử mở lại trình duyệt xác minh hoặc nhập cookies thủ công.",
                499,
            ),
            Self::ExportFailed => (
                "Xuất tệp CBZ/PDF/ZIP thất bại.",
                "Kiểm tra quyền ghi thư mục, dung lượng trống và trạng thái các ảnh đã tải.",
                500,
            ),
            Self::Cancelled => (
                "Tác vụ đã bị huỷ.",
                "Bạn có thể bấm 'Thử lại' để tải lại chapter này bất cứ lúc nào.",
                499,
            ),
            Self::InvalidUrl => (
                "URL không hợp lệ hoặc giao thức không được hỗ trợ.",
                "Nhập URL đầy đủ bắt đầu bằng http:// hoặc https://.",
                400,
            ),
            Self::PrivateHostBlocked => (
                "Đã chặn truy cập địa chỉ mạng nội bộ / loopback.",
                "Chỉ dùng URL công khai, hoặc bật cho phép host nội bộ trong Cài đặt.",
                400,
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: String,
    pub http_status: u16,
    pub detail: Option<String>,
}

impl AppError {
    pub fn new(code: ErrorCode) -> Self {
        let (msg, hint, http_status) = code.catalog();
        Self {
            code,
            message: msg.to_string(),
            hint: hint.to_string(),
            http_status,
            detail: None,
        }
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn with_http_status(mut self, status: u16) -> Self {
        self.http_status = status;
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        let d = detail.into();
        if !d.is_empty() {
            self.detail = Some(d);
        }
        self
    }

    pub fn to_json(&self) -> Value {
        let mut inner = Map::new();
        inner.insert(
            "code".to_string(),
            Value::String(self.code.as_str().to_string()),
        );
        inner.insert("message".to_string(), Value::String(self.message.clone()));
        inner.insert("hint".to_string(), Value::String(self.hint.clone()));
        if let Some(detail) = &self.detail {
            inner.insert("detail".to_string(), Value::String(detail.clone()));
        }
        json!({ "error": Value::Object(inner) })
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for AppError {}

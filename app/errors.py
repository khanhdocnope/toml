from typing import Any, Dict, Optional

ERROR_CATALOG: Dict[str, Dict[str, Any]] = {
    "NETWORK": {
        "message": "Lỗi kết nối mạng hoặc quá thời gian chờ.",
        "hint": "Kiểm tra kết nối Internet, thử lại sau hoặc dùng chế độ trình duyệt.",
        "http_status": 502,
    },
    "HTTP_403": {
        "message": "Trang nguồn từ chối truy cập (403 Forbidden).",
        "hint": "Thêm hoặc cập nhật cookies cho tên miền này trong Cài đặt rồi thử lại.",
        "http_status": 403,
    },
    "HTTP_404": {
        "message": "Không tìm thấy trang hoặc ảnh (404 Not Found).",
        "hint": "Kiểm tra lại URL xem truyện/chapter còn tồn tại trên trang nguồn hay không.",
        "http_status": 404,
    },
    "HTTP_429": {
        "message": "Gửi quá nhiều yêu cầu tới máy chủ nguồn (429 Too Many Requests).",
        "hint": "Giảm số kết nối song song, tăng độ trễ trong Cài đặt và thử lại sau.",
        "http_status": 429,
    },
    "HTTP_5XX": {
        "message": "Máy chủ nguồn đang gặp lỗi nội bộ (5xx).",
        "hint": "Trang nguồn có thể đang quá tải, vui lòng thử lại sau ít phút.",
        "http_status": 502,
    },
    "CLOUDFLARE_CHALLENGE": {
        "message": "Trang web yêu cầu xác minh chống bot (Cloudflare).",
        "hint": "Thêm hoặc cập nhật cookies hợp lệ cho tên miền này trong Cài đặt.",
        "http_status": 403,
    },
    "NO_IMAGES": {
        "message": "Không tìm thấy ảnh hợp lệ trên trang này.",
        "hint": "Thử bấm 'Thử lại chapter' để tải bằng trình duyệt hoặc kiểm tra lại URL.",
        "http_status": 422,
    },
    "LOW_CONFIDENCE": {
        "message": "Độ tin cậy nhận diện nội dung quá thấp.",
        "hint": "Kiểm tra xem URL có đúng là trang chapter hoặc trang danh sách truyện không.",
        "http_status": 422,
    },
    "INVALID_IMAGE": {
        "message": "Tệp ảnh tải về bị hỏng, cụt hoặc không hợp lệ.",
        "hint": "Thử tải lại ảnh lỗi hoặc điều chỉnh ngưỡng lọc ảnh trong Cài đặt.",
        "http_status": 422,
    },
    "DISK_FULL": {
        "message": "Không đủ dung lượng ổ đĩa trống để lưu tệp.",
        "hint": "Giải phóng dung lượng ổ đĩa hoặc đổi thư mục lưu trong Cài đặt.",
        "http_status": 507,
    },
    "BROWSER_MISSING": {
        "message": "Chưa cài đặt trình duyệt Chromium cho Playwright.",
        "hint": "Chạy lệnh 'playwright install chromium' trong terminal rồi thử lại.",
        "http_status": 503,
    },
    "GUI_UNAVAILABLE": {
        "message": "Môi trường hiện tại không có giao diện đồ hoạ để mở cửa sổ trình duyệt.",
        "hint": "Hãy dán hoặc tải lên file cookies thủ công trong Cài đặt -> Quản lý Cookies.",
        "http_status": 400,
    },
    "VERIFICATION_CANCELLED": {
        "message": "Đã huỷ quá trình xác minh trình duyệt.",
        "hint": "Thử mở lại trình duyệt xác minh hoặc nhập cookies thủ công.",
        "http_status": 499,
    },
    "EXPORT_FAILED": {
        "message": "Xuất tệp CBZ/PDF/ZIP thất bại.",
        "hint": "Kiểm tra quyền ghi thư mục, dung lượng trống và trạng thái các ảnh đã tải.",
        "http_status": 500,
    },
    "CANCELLED": {
        "message": "Tác vụ đã bị huỷ.",
        "hint": "Bạn có thể bấm 'Thử lại' để tải lại chapter này bất cứ lúc nào.",
        "http_status": 499,
    },
    "INVALID_URL": {
        "message": "URL không hợp lệ hoặc giao thức không được hỗ trợ.",
        "hint": "Nhập URL đầy đủ bắt đầu bằng http:// hoặc https://.",
        "http_status": 400,
    },
    "PRIVATE_HOST_BLOCKED": {
        "message": "Đã chặn truy cập địa chỉ mạng nội bộ / loopback.",
        "hint": "Chỉ dùng URL công khai, hoặc bật cho phép host nội bộ trong Cài đặt.",
        "http_status": 400,
    },
}


class AppError(Exception):
    """Application-level error with standardized code, Vietnamese message, hint, and HTTP status."""

    def __init__(
        self,
        code: str,
        message: Optional[str] = None,
        hint: Optional[str] = None,
        http_status: Optional[int] = None,
        detail: Optional[str] = None,
    ) -> None:
        entry = ERROR_CATALOG.get(code, {})
        self.code: str = code
        self.message: str = message if message is not None else entry.get("message", f"Lỗi không xác định ({code}).")
        self.hint: str = hint if hint is not None else entry.get("hint", "Vui lòng thử lại hoặc kiểm tra nhật ký.")
        self.http_status: int = int(http_status if http_status is not None else entry.get("http_status", 500))
        self.detail: Optional[str] = detail
        super().__init__(self.message if not detail else f"{self.message} ({detail})")

    def to_dict(self) -> Dict[str, Any]:
        data: Dict[str, Any] = {
            "code": self.code,
            "message": self.message,
            "hint": self.hint,
        }
        if self.detail:
            data["detail"] = self.detail
        return data

    def to_payload(self) -> Dict[str, Any]:
        return {"error": self.to_dict()}


def make_error_payload(code: str, detail: Optional[str] = None) -> Dict[str, Any]:
    """Build a standardized JSON error response payload for the given error code."""
    entry = ERROR_CATALOG.get(code, {})
    err: Dict[str, Any] = {
        "code": code,
        "message": entry.get("message", f"Lỗi không xác định ({code})."),
        "hint": entry.get("hint", "Vui lòng thử lại hoặc kiểm tra nhật ký."),
    }
    if detail:
        err["detail"] = detail
    return {"error": err}

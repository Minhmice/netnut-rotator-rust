# Lịch sử quota Codex theo tài khoản

## Mục tiêu và phạm vi

Xem quota còn lại của từng tài khoản qua hai cửa sổ 5h và Weekly. Giữ panel Wry, Accounts và Pulse hiện tại. Không đổi rotation, lịch poll, dependency hoặc DB 9Router. Không đọc lịch sử request/token hay nội suy % quota trước thời điểm Rotator bắt đầu ghi.

## Phương án đã chọn

Chỉ truy vấn và gửi lịch sử của tài khoản đang xem khi nhấn `Quota history` trong chi tiết tài khoản. Không tải sẵn cả roster: cách đó mở biểu đồ nhanh hơn nhưng tăng RAM và dữ liệu IPC khi người dùng chỉ xem panel. Không giữ lịch sử của tài khoản hoặc tab đã đóng trong WebView.

## Ghi và giữ dữ liệu

- Lưu vào SQLite hiện có, theo định danh router + tài khoản + thời điểm quan sát. Mỗi bản ghi có % còn lại và reset riêng cho 5h/Weekly. Giữ 30 ngày; gộp các lần đọc trùng tài khoản trong cùng phút, dùng quan sát mới nhất. Dùng lại lần poll active và standby hiện có, không ghi lại bản cache ở timestamp mới, không thêm API call. Standby chưa được poll trong một khoảng thời gian không có mẫu trong khoảng đó.
- Quota hợp lệ bằng 0 là một mẫu. Thiếu hoặc sai cửa sổ, lỗi HTTP và số 0 tổng hợp từ HTTP 429 dùng cho quyết định rotation không phải mẫu 0 thực. Giữ cửa sổ còn lại nếu có dữ liệu; không nối đường qua khoảng mất dữ liệu hay nối qua reset như cùng một chu kỳ.
- Không ghi bí mật. Không trộn tài khoản cùng ID ở hai router. Lỗi lưu lịch sử không đổi quyết định rotation hay vô hiệu hóa panel.

## Xem dữ liệu

- Nút `Quota history` nằm trong chi tiết tài khoản ở Accounts. Hai biểu đồ đường 5h và Weekly dùng cùng thời gian và trục 0–100%. Mặc định 7 ngày; xem được 24 giờ hoặc 30 ngày. Nếu dữ liệu thiếu, hiển thị khoảng trống và trạng thái thích hợp cho từng cửa sổ; có nhãn đọc màn hình và thao tác bàn phím.
- Chỉ yêu cầu dữ liệu cho router, tài khoản và khoảng thời gian đang mở. Đóng chi tiết, rời Accounts hoặc đổi router thì bỏ dữ liệu hiện tại; phản hồi cũ không ghi đè biểu đồ mới. Browser chỉ biết nhãn tài khoản nội bộ hiện có, không nhận ID 9Router thực. Giới hạn payload cho mỗi khoảng xem; khi gom mẫu phải giữ đáy 0%, đỉnh và dấu ngắt/reset.

## Kiểm chứng

Kiểm tra ghi/purge/mở lại DB, tách router và tài khoản, không thêm request, phân biệt 0 thật với null/HTTP 429, reset và khoảng trống; chart chỉ tải khi mở, bỏ phản hồi cũ và không lọt ID thật qua IPC. Dùng fixture, không ghi lên 9Router thật. Smoke test panel trên trình duyệt với dữ liệu đủ, thiếu một cửa sổ và rỗng.

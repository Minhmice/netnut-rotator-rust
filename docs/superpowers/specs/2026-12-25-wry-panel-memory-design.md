# Giảm RAM panel Wry khi đang mở

## Mục tiêu và phạm vi

Giảm bộ nhớ khi panel mở hoặc nhận nhiều lần cập nhật. Giữ Wry, giao diện và thao tác hiện tại: tray, Pocket, pin, các tab, focus, cuộn, hàng mở rộng, biểu đồ và chuyển động. Giữ nguyên chế độ `--background` và vòng đời mở/đóng WebView. Không đổi engine rotation, lịch poll, cấu hình, database, dependency hay cách đóng gói. Rotation Weekly, lịch sử quota và README không thuộc đợt này.

## Các hướng đã cân nhắc

- **Giữ Wry và giảm việc thừa trong panel — đã chọn.** Bảo toàn trải nghiệm desktop; giảm dữ liệu truyền và công việc render. Không loại bỏ chi phí cố định của WebView.
- **Dùng cùng giao diện trong trình duyệt hệ thống.** Bỏ WebView nhúng nhưng đổi trải nghiệm mở panel từ tray; không bảo đảm tổng bộ nhớ trên máy giảm. Không chọn.

## Thiết kế đề xuất

1. **Đo trước.** So cùng máy, release build và dữ liệu đầu vào: tray-only, panel mở ổn định, sau một chuỗi snapshot cố định, rồi sau khi đóng. Tách bộ nhớ tiến trình app khỏi các tiến trình renderer liên quan; không dùng RSS của riêng app để kết luận về cả panel. Ghi nhận cả RAM ổn định và đỉnh để phân biệt chi phí nền với cấp phát ngắn hạn. Dùng dữ liệu thử lặp lại, không cần credentials thật.
2. **Gửi ít dữ liệu hơn.** Giữ snapshot đầu đủ để mở panel; các lần sau bỏ lần cập nhật không đổi và tránh gửi lại lịch sử không đổi. Chỉ cấp dữ liệu biểu đồ/timeline mà màn hình đang dùng và nạp đúng khi chuyển tab hoặc range. Giữ nguyên cách gom điểm biểu đồ, tooltip và cách thể hiện dữ liệu thiếu. WebView chỉ nhận dữ liệu hiển thị, không nhận router ID hay credentials.
3. **Cập nhật đúng phần đang hiển thị.** Giữ DOM của các phần không đổi khi nhận snapshot; không dựng lại toàn bộ `.app` cho thay đổi trạng thái/quota/RPM thông thường. Giữ hành vi focus, cuộn, chi tiết đang mở và animation; trạng thái cảnh báo, nút đang bận và sự kiện tay phải cập nhật như cũ. Chọn mức cập nhật theo số đo và độ đơn giản, không thêm framework hay viết bộ diff DOM tổng quát.

## Tiêu chí nghiệm thu

- Đối chiếu cùng kịch bản trước/sau: RAM khi panel mở hoặc đỉnh khi cập nhật giảm lặp lại được, không làm tray-only hay bộ nhớ sau khi đóng tăng đáng kể. Công bố số thực đo; nếu renderer chiếm phần lớn và phần sửa không giảm RAM đáng kể, báo giới hạn thay vì gọi là đã fix RAM.
- Kiểm tra panel thật ở cả trạng thái thường/Pocket, tab/range, focus bàn phím, cuộn, hàng đang mở, kiểm tra quota, và mở lại sau khi đóng. Kiểm tra snapshot đầu, bản cập nhật không đổi, và lịch sử cập nhật sau khi đổi tab/range. Ghi rõ nền tảng chưa đo hoặc chưa kiểm tra trực tiếp.

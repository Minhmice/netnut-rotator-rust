# Codex rotation: quota 5h và Weekly

## Mục tiêu

Ưu tiên kích hoạt tài khoản còn nhiều quota Weekly nhất mà vẫn đủ quota 5h. Không kích hoạt tài khoản đã hết Weekly hoặc chưa xác minh được Weekly. Giữ cơ chế poll, chuyển slot an toàn và giao diện hiện tại; không thêm lịch sử quota, thiết lập hay dependency.

## Phương án đã chọn

Weekly là tiêu chí xếp hạng đầu tiên sau khi lọc tài khoản đủ điều kiện. Nếu Weekly bằng nhau, giữ thứ tự hiện tại: ưu tiên thủ công, % 5h giảm dần, thời điểm reset 5h rồi ID. Phương án giữ ưu tiên thủ công đứng đầu không được chọn vì có thể bật tài khoản Weekly thấp hơn.

## Hành vi

- Đọc Weekly cùng quota 5h từ phản hồi quota Codex hiện có. Xác thực độc lập hai cửa sổ; thiếu hoặc lỗi không đồng nghĩa với 0%. Không biến lỗi chung của endpoint thành bằng chứng Weekly đã hết.
- Fill hoặc replace chỉ chọn standby có 5h > 20% và Weekly > 0%. Dùng cùng điều kiện trong kiểm tra đủ điều kiện trước khi chuyển, gồm cả luồng phục hồi; không cho phép ứng viên Weekly bằng 0 hoặc không rõ vượt qua nhờ dữ liệu 5h tốt.
- Active có Weekly = 0% cần được xét thay, ngay cả khi 5h còn nhiều. Weekly không rõ tự nó không kích hoạt việc tắt; quota 5h chạm ngưỡng 5–10% hoặc lỗi tài khoản đã xác nhận vẫn được xử lý theo cơ chế hiện tại. Không tính active có Weekly = 0% là slot khỏe để bảo vệ khi chuyển hoặc scale-down. Giữ các điều kiện hiện có về slot sống sót, xác nhận, pending requests và nhật ký chuyển slot.
- Giữ % và reset 5h riêng cho UI/forecast hiện tại; không hiển thị Weekly như quota 5h. Chưa đổi quy tắc thao tác thủ công của người vận hành ngoài luồng rotation tự động.

## Kiểm chứng

Dùng fixture parser cho đủ hai cửa sổ, Weekly thiếu/sai và Weekly bằng 0. Kiểm tra ưu tiên Weekly hơn rank thủ công, tie-break khi Weekly bằng nhau, giữ điều kiện 5h > 20%, thay active Weekly 0%, và không tắt active chỉ vì Weekly không rõ. Kiểm tra đường xác nhận lại chặn standby vừa tụt về 0 hoặc mất dữ liệu; không cần ghi lên 9Router thật.

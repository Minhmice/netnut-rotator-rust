# Netnut Rotator 0.4.0 — an toàn pool và cập nhật private

## Mục tiêu và phạm vi

Người dùng chọn 20 cải tiến dưới đây cùng #51, phương án A cho macOS arm64 và Windows x64, thực hiện bằng subagent. Mục tiêu: hiểu quyết định trước khi thay slot, phát hiện thiếu quota, giữ panel nhẹ và cập nhật không làm mất dữ liệu. Giữ Rust, Wry, UI hiện hữu, lịch poll và 2–8 slot. Không thêm server, mở mã nguồn, cấp quyền GitHub chung, ghi router thật trong test, đổi phiên bản đã phát hành hoặc tự động triển khai bản chưa xác minh. Phiên bản đích 0.4.0; không retag 0.3.0. Các chi tiết kỹ thuật và mặc định dưới đây là đề xuất của người thiết kế.

## Approaches

- **A — GitHub Releases của repo private, đã chọn.** Không đổi quyền công khai hay vận hành hạ tầng riêng. Mỗi máy cần quyền đọc repo và thông tin xác thực riêng. Người không được đọc source không thuộc phạm vi.
- B — repo phân phối công khai riêng: không cần cấp quyền đọc source nhưng công khai binary, thêm đồng bộ phát hành. Không chọn.
- C — dịch vụ phân phối: kiểm soát người nhận riêng, đổi lại vận hành backend và quản lý quyền. Không chọn. Actions artifacts chỉ phục vụ CI, không làm kênh stable.

## A. Một nguồn quyết định trong Rust

- #1 Giải thích từng standby bằng cùng bộ đánh giá với engine, không suy từ % đã làm tròn. Phân biệt tắt tay, chưa đọc, quá hạn/reset, lỗi tài khoản, quota thiếu, không đạt và thua xếp hạng. Chỉ tự bật khi 5h >20%, Weekly >0%, cả hai hợp lệ. Xếp Weekly giảm, rồi priority, 5h, reset 5h sớm, ID. Weekly 0 khiến active cần thay; Weekly thiếu riêng lẻ không loại active. Không thay ngoại lệ bật thủ công hiện hành.
- #2 Preview dùng snapshot, target thực, trạng thái pause, pending từng ID, intent và thứ tự thật. Trả giữ/chờ/đề xuất bật, thay, giảm slot cùng lý do; thiếu bằng chứng phải ghi chờ. Không gọi API, cấp threshold, đổi timer, ghi DB hay cấp quyền ghi. Recheck trước thao tác thật, kể cả lúc phục hồi.
- #3 Nâng cảnh báo hiện có thành ngưỡng dự phòng tối thiểu 1–8, mặc định 1. Loại manual-off. Chỉ báo khi inventory mới và số đủ cộng số chưa rõ vẫn thấp hơn ngưỡng. Giữ cooldown 600 giây, không báo trùng; đủ lại thì kết thúc sự cố.
- #5 Ghi thời điểm bắt đầu cùng intent, hiển thị tuổi và bước chờ, phân biệt pause, pending dương/không rõ, inventory lệch, quota chưa xác nhận, lỗi phản hồi. Intent cũ thiếu tuổi hiện không rõ. Không phát lại PUT chỉ do timeout. Trước khi tắt slot cũ sau khi đã bật slot mới, kiểm tra lại successor, inventory và pending; khi phải drain trước ở giới hạn slot, xác minh ứng viên trước drain và trước khi bật. Không tắt nếu không chứng minh an toàn.
- #16 Kiểm tra hợp đồng theo thao tác thay vì phỏng đoán theo số phiên bản. Inventory không hợp lệ chặn ghi; pending không hợp lệ chặn tắt; quota thiếu chặn tự bật; RPM thiếu chặn scale theo tải. Không khóa vì thiếu token/strategy. HTTP 429 là giới hạn tần suất, không phải 0% hay lỗi credential. Đọc lại inventory sau ghi không chắc chắn. Cùng quy tắc ở luồng thường và phục hồi.

## B. Quota và sự kiện

- #11 Lịch reset toàn pool theo giờ địa phương, tối đa hai mốc/tài khoản từ số đo có thật, kể cả WeeklyOnly. Phân biệt đã quá hạn, chưa rõ và manual-off. Không coi reset là xác nhận đủ quota.
- #12 ETA Weekly độc lập ETA 5h, chỉ cho active. Dùng cửa sổ hữu hạn các quan sát mới cùng chu kỳ, không đếm snapshot trùng. Ít nhất ba mẫu với hai lần giảm; cho phép plateau. Ước tốc độ theo thời gian thực, độ tin cậy định tính theo số lần giảm, độ dài và độ ổn định. Thiếu reset, mẫu cũ, tăng quota, đổi chu kỳ, hoặc dự kiến cạn sau reset thì ẩn. 80/70/60 cách nhau 60 giây cho 360 giây còn lại nếu reset sau một giờ.
- #14 Marker xác nhận Activated/Retired và Enabled/Disabled theo đúng router, account và range. Lưu 30 ngày, truy vấn riêng giới hạn 100 marker gần nhất kèm dấu cắt, không lấy 100 sự kiện toàn pool thay cho lịch sử cá nhân. Pulse vẫn 7 ngày/100 sự kiện. Không suy sự kiện từ biến động %.
- #19 Lưu mã lý do hữu hạn cho từng cửa sổ từ quan sát có bằng chứng. Phân biệt thiếu dữ liệu, 429, lỗi xác thực, reset và ngắt khi gom mẫu; không suy app tắt/mất mạng chỉ từ khoảng trống. Giữ 0% thật và mẫu hợp lệ cuối thật. Không lưu response thô. Chỉ tải khi mở account, range 1/7/30 ngày, tối đa 768 điểm mỗi chuỗi và metadata có giới hạn tương ứng; bỏ phản hồi sai revision/router/account.
- Migration trong transaction mở DB, ưu tiên bảng bổ sung hoặc cột nullable, INSERT tường minh. Gắn router cho event cũ chỉ khi có bằng chứng; không gán lịch sử mơ hồ cho router mới. Giữ settings, manual-off, priority, thresholds, intent và lịch sử; không dựng lại dữ liệu đã xóa. Test đổi router trùng ID và nâng từ DB phiên bản trước.

## C. Panel và tray

- #21 Tìm theo nhãn Account 01/A01/01, lọc theo trạng thái và manual-off, không đưa ID thực, URL, email hoặc credential vào WebView. Giữ focus, con trỏ, cuộn, hàng mở qua poll. Khi nhập không kích hoạt phím tắt. Điều hướng trực tiếp phải thấy account đích.
- #23 Sắp ổn định trong nhóm theo Weekly giảm hoặc reset 5h/Weekly gần trước, thiếu cuối, 0 khác thiếu. Không sửa thứ tự engine, priority hay gắn thao tác theo chỉ số hàng.
- #24 Tray cập nhật healthy/active, target và số standby đủ điều kiện kể cả khi tổng active không đổi. Dùng cùng policy Rust; thiếu quan sát hiện không rõ, dữ liệu cũ có nhãn.
- #28 Pulse lọc cục bộ theo loại, tài khoản và thời gian, không thay phạm vi biểu đồ. Kết quả rỗng không làm hiện timeline tổng hợp thay thế. Giữ bộ lọc khi poll và đổi range.
- #30 Trước khi tắt, hiện số active/healthy còn lại, standby đủ điều kiện, trạng thái rotation và hậu quả manual-off. Không hứa tự bù. Xác nhận gắn với router, account, trạng thái và tác động; nếu thay đổi thì hủy, không ghi block hoặc PUT. Kiểm tra inventory và pending mới ở backend. Hủy không làm đổi switch. Kiểm chứng bằng bàn phím, Pocket và panel thường.

## D. Hiệu năng

- #31 Đo release cùng máy và fixture cô lập, 5 lượt tray, Pulse 24h, quota 30 ngày và sau đóng. Báo RSS trung vị/đỉnh và CPU trung vị app, WebView liên quan và tổng. Không cộng toàn bộ WebKit hệ thống. Nếu thiếu attribution, ghi chưa đo được, không thế bằng Chromium. Không tuyên bố giảm RAM nếu không có số đo.
- #32 Đo byte UTF-8 và số lần gửi IPC thực tế theo trang với roster cố định, RPM 24h, 100 sự kiện và quota dày. Đo thời gian render riêng. Chốt trần từ baseline có thể lặp, CI phát hiện vượt ngân sách; snapshot y nguyên không gửi, không chuyển lịch sử không đổi. Không bỏ dữ liệu để đạt trần.
- #35 Gộp Refresh từ tray và panel; trong một poll đang chạy, tối đa một lượt sau cho các yêu cầu đến sau khi bắt đầu. Không gộp Pause hay thao tác tài khoản, không thay lịch usage/standby hoặc làm mất reconnect. Fixture chặn poll, gửi 20 Refresh xen Pause, nhả poll và kiểm đếm; sau lỗi vẫn refresh được.

## E. Phát hành và tự cập nhật

- #42 CI chạy app từ DMG và EXE sau cài NSIS trong môi trường GUI cô lập. Chế độ smoke không đọc credential thật, không autostart, không updater, không mở router. Xác nhận DB, tray và tín hiệu sau render, thoát sạch trong 30 giây. Exit 0 do app.lock không đủ. Không bỏ qua lỗi render.
- #43 Cargo là nguồn version. Kiểm tag stable vX.Y.Z, lock, version chạy thật, Info.plist, Windows VERSIONINFO, NSIS và manifest. Không publish khi lệch. Push main chỉ build/test. Job publish riêng có quyền ghi tối thiểu cho tag bảo vệ, chỉ sau kiểm tra cả hai nền tảng. Draft đủ asset và chữ ký mới publish.
- #44 Ký macOS Developer ID Application, hardened runtime, timestamp, bundle ID hiện tại. Notarize và staple app rồi DMG cuối, kiểm tra Team ID, Gatekeeper và ticket. Keychain tạm trên runner, không in bí mật. Thiếu thông tin ký thì chặn stable, không dùng ad-hoc. Bản CI thử phải phân biệt rõ với stable.
- #51 Người dùng cấu hình quyền đọc riêng cho repo Minhmice/netnut-rotator-rust qua luồng native, lưu ở Keychain/Credential Manager; không đưa token vào JS, URL, log, SQLite hay binary. Không chuyển Authorization khi redirect sang host khác. Cho phép xóa quyền và tắt update. Khi đã cấu hình, kiểm lúc mở và mỗi 6 giờ ngoài vòng poll, có kiểm thủ công, tải nền với giới hạn dung lượng và thời gian. Không có quyền, offline hoặc lỗi thì giữ app chạy, không chặn rotation.
- Chỉ lấy stable mới hơn, không draft/prerelease/bằng/thấp hơn. Ký manifest độc lập bằng khóa phát hành, ghim khóa công khai trong app; dùng thư viện xác minh chuẩn. Ràng buộc sản phẩm, phiên bản, OS, arch, tên, kích thước và SHA-256 asset cuối. Xác minh trước thực thi; macOS kiểm thêm danh tính nhà phát hành. Không tự tạo hoặc commit khóa bí mật. Cài bản đầu có updater bằng tay; không ép app 0.3.0 đang cài cập nhật chính nó.
- Tự cài lúc thoát an toàn, có nút cài và mở lại ngay khi an toàn. Khi Quit chủ động không tự bật lại; lần mở kế tiếp phải kiểm tra sức khỏe. Tạm ngừng nhận ghi mới, chờ engine xác nhận không có intent, thao tác ghi hay xác nhận đang dở. Nếu chưa an toàn thì hoãn cài, không xóa intent. Helper chờ tiến trình thoát và khóa được nhả, xác minh lại gói, giữ bản trước và snapshot DB nhất quán, thay đúng vị trí hoặc chạy NSIS đúng phạm vi. Thiếu quyền thì báo, không vượt bảo vệ OS. Không thay .env hay cấu hình đăng nhập.
- Trước khi cho phép ghi router từ bản mới, kiểm tra khởi động, schema và tray; nếu thất bại thì phục hồi bản trước và DB tương thích, tránh vòng lặp retry. Ghi trạng thái update bền vững để xử lý mất điện; không ghi đè dữ liệu mới sau khi đã commit thành công. Test nâng hai bản thử liên tiếp trên cả hai OS, sai chữ ký, đổi một byte, sai arch, mất mạng, thiếu quyền, đang handoff, restart lỗi, rollback. Không publish thật khi chưa có đủ khóa và quyết định phát hành.

## Ràng buộc tích hợp sau phản biện

- Tuổi mẫu dùng đồng hồ đơn điệu, nhỏ hơn standby_interval với standby hoặc interval với active. Reset đã biết phải còn ở tương lai; không có giờ reset không đồng nghĩa hết quota. Nếu đồng hồ lệch làm chuỗi timestamp đi ngược, ngừng dự báo tới khi có đủ mẫu mới. Tray và xác nhận chỉ đếm standby đã đủ, số chưa rõ hiển thị riêng và chỉ dùng để tránh cảnh báo sai. Không dùng readback dành cho hiển thị để cấp quyền ghi.
- Preview chỉ tham khảo. Khi mở xác nhận, Rust cấp mã một lần gắn với tác động hiện tại, vô hiệu khi thay đổi router/account hoặc tác động. Trước tắt trong handoff, đọc mới inventory và pending của slot cũ trong cùng lần thử; sau khi đã bật successor còn phải xác nhận active và cả hai quota đủ chuẩn. Nếu không rõ, giữ slot cũ đến khi xác minh được, không có timeout ép tắt. Marker chỉ ghi khi đã xác nhận trạng thái qua inventory; mất phản hồi không tự tạo marker. Truy vấn giới hạn đúng router hiện tại và ID, kể cả sau đổi liên kết.
- Xác thực bằng fine-grained PAT chỉ đọc Contents của đúng repo do từng người nhập qua giao diện native. Xóa cục bộ không thu hồi trên GitHub; hướng dẫn thu hồi tại GitHub. Chỉ tự thay app cài tại Applications hệ thống hoặc người dùng có quyền ghi, hoặc NSIS per-user đúng đường dẫn đã đăng ký. DMG, bản chạy từ source, nhiều phiên đang giữ gói hoặc cài ngoài phạm vi: báo cập nhật thủ công, không tự nâng quyền. Khóa độc quyền cả đích cài lẫn thư mục dữ liệu. Đóng panel không phải Quit. Thiếu smoke GUI thật trên bất kỳ nền tảng nào đều chặn publish stable.
- Trên cả hai OS: ghi nhật ký update nguyên tử ngoài SQLite, không chứa secret. Sau khi app cũ dừng ghi và thoát, khóa cài đặt, tạo snapshot DB nhất quán rồi mới thay gói. Bản mới chạy ở chế độ kiểm tra, chưa nhận thao tác người dùng hay ghi router. Sau khi khóa instance, migration và kiểm tra DB, khởi tạo tray và vòng sự kiện thành công, xác nhận với helper trong 30 giây tính từ lúc bắt đầu chạy thử. Ghi mốc commit bền vững trước khi cho phép ghi bình thường. Nếu lỗi trước commit thì dừng tiến trình mới, phục hồi đồng bộ DB và app; lỗi sau commit không tự khôi phục DB. Khi Quit chủ động, chờ lần mở sau để kiểm tra, không tính thời gian app chưa mở vào timeout. Khôi phục sau mất điện dựa vào mốc bền vững, không chạy lại bản lỗi tự động.

## Phân công và tiêu chí bàn giao

Chia module policy, lưu trữ, UI, hiệu năng và release độc lập. Một người tích hợp sở hữu cấu trúc dùng chung, IPC, runtime và manifest; không giao hai agent ghi cùng file một đợt. Builder chọn tên kiểu, bố cục nhỏ trong UI hiện có, thư viện chuẩn phù hợp và cách tổ chức test. Đo trước khi đổi. Bàn giao tách kết quả Rust, Chromium, Wry, CI từng OS và thử update thật; ghi rõ giới hạn thiếu runner/chứng chỉ thay vì coi thử nội bộ là phát hành thành công.

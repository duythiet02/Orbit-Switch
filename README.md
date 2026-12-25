# Orbit 0.6.0

Orbit quản lý tài khoản và kết nối cho các ứng dụng lập trình trên Windows 10/11 x64. Giao diện hỗ trợ tiếng Việt và tiếng Anh. Để chạy bản phát hành, mở `Orbit.exe` trên máy có Microsoft Edge WebView2 Runtime.

## Kết nối

- **Direct Switch** ghi cấu hình vào ứng dụng được chọn. Có thể đóng Orbit sau khi áp dụng.
- **Local Router** nhận yêu cầu qua `127.0.0.1:15721`, chuyển đổi giao thức và chọn kết nối dự phòng. Giữ Orbit chạy khi dùng chế độ này.
- **MCP & Skills** quản lý máy chủ MCP, kỹ năng và chỉ dẫn theo ứng dụng.
- **Token & chi phí** tổng hợp số liệu cục bộ và lượt gọi qua bộ định tuyến. Giá hiển thị là ước tính.

## Tài khoản

| Ứng dụng | Cách quản lý |
| --- | --- |
| Antigravity | Dùng CLI `agy` để kiểm tra đăng nhập và hạn mức. Liên kết hồ sơ Chrome cho lần đăng nhập đầu tiên. |
| Codex | Quản lý phiên trong `~/.codex/auth.json`. |
| Claude Code | Lưu tệp thông tin đăng nhập và trường `oauthAccount` trong `~/.claude.json`. |
| Gemini CLI | Lưu phiên và danh sách tài khoản Google của CLI. |
| OpenCode | Quản lý phiên từ `~/.local/share/opencode/auth.json`. |
| Claude Desktop | Mở trang đăng nhập qua hồ sơ Chrome đã chọn. Ứng dụng tự quản lý phiên. |

Khi đăng nhập hoặc chuyển tài khoản Antigravity, Orbit đối chiếu email và lưu `plan_tier` nếu CLI cung cấp. Khi thiếu thông tin này, Orbit có thể ước lượng gói từ hạn mức và số token. Nhãn **Pro / Ultra** cho biết chưa đủ dữ liệu để phân biệt hai gói. Bấm vào nhãn để chọn thủ công hoặc quay lại chế độ tự động.

## Dữ liệu cục bộ

Orbit lưu cấu hình và phiên trong `%LOCALAPPDATA%\OrbitDirect`. Windows DPAPI bảo vệ dữ liệu theo người dùng Windows. Bản xuất JSON không kèm phiên đăng nhập và mặc định loại bỏ khóa API.

Nếu gặp lỗi đọc kho phiên, giữ nguyên các tệp `.dat` và kiểm tra quyền truy cập của tài khoản Windows trước khi khôi phục bản sao lưu.

## Đóng gói và kiểm thử

Trên Windows, `npx tauri build --no-bundle` tự thay đường dẫn máy build bằng `/build` khi biên dịch Rust. Lệnh `cargo build` trực tiếp bỏ qua cấu hình Tauri. Script `package.ps1` kiểm tra đường dẫn trước khi thay thế `Orbit.exe`.

Cần Rust MSVC, Visual Studio C++ Build Tools, WebView2, Node.js 22 và npm. Chạy các lệnh sau từ thư mục dự án trong PowerShell. Lệnh đóng gói thay thế `Orbit.exe` ở thư mục gốc.

```powershell
npm ci
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked
npx tauri build --no-bundle
powershell.exe -NoProfile -File .\package.ps1
powershell.exe -NoProfile -File .\smoke.ps1 -Build release
powershell.exe -NoProfile -File .\login-smoke.ps1 -Build release
powershell.exe -NoProfile -File .\accounts-smoke.ps1 -Build release
```

Các kiểm thử có đánh dấu `ignored` cần bản release, CLI đã đăng nhập và tài khoản đang hoạt động trong Orbit. Chạy riêng bằng `cargo test --manifest-path src-tauri/Cargo.toml --locked -- --ignored --test-threads=1`.

Sau khi đóng gói, có thể dùng `cargo clean --manifest-path src-tauri/Cargo.toml` để xóa kết quả biên dịch Rust. Lần build tiếp theo sẽ biên dịch lại các thư viện.

## Giấy phép

Copyright © 2026 Duy Thiết. Mã nguồn Orbit được phát hành theo [GNU GPL phiên bản 3](LICENSE) (`GPL-3.0-only`).

Khi phân phối bản thực thi, hãy cung cấp mã nguồn tương ứng theo GPLv3. Các biểu tượng bên thứ ba giữ [giấy phép và thông tin ghi công riêng](public/brands/SOURCES.txt).

## Ghi nhận

Phát triển bởi Duy Thiết. Thiết kế tham khảo [CC Switch](https://github.com/farion1231/cc-switch) và 9Router. Nguồn biểu tượng và giấy phép nằm trong [public/brands](public/brands/SOURCES.txt).

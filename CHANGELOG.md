# Changelog

## 尚未发布

- Stream 详情顶部新增「消费者组」。支持按组名和消费者查询、查看待确认消息与前后文，以及可选的定时刷新。查询不会确认、认领消息或改变消费进度。

- Stream 可按最近 5、15、30 分钟、1 小时、6 小时、今天、自定义本地时间或条目 ID 查询。点击「浏览消息」或「搜索内容」时确定范围，可选新到旧或旧到新。
- 关键词留空时按范围翻页，每页最多 200 条。点击时间或 ID 可复制，点击正文可打开详情，右键或「⋯」可查看前后 1、5、30 分钟的消息，或把该 ID 设为查询边界。
- 消息时间由 Stream ID 的毫秒部分换算。自定义 ID 或业务事件的发生时间可能与显示时间不同。

## RedisRust v0.3.1

- 新建和编辑连接时分别填写 Host 与端口，默认端口为 6379。可直接粘贴 `host:port`、Redis URI 或多个节点。连接时根据 TLS 设置选择协议，粘贴 `rediss://` 会启用 TLS。
- 修复已有连接时新建表单误选第一项、右键编辑连接可能打不开的问题。
- 容器内容搜索由 Rust 分批读取和匹配，界面接收命中行及进度。搜索不建立本地正文索引，重新搜索会重新读取 Redis。
- Stream 支持按本地时间或条目 ID 限定闭区间，按从新到旧的顺序搜索正文。搜索中可直接打开命中行，进度更新不会关闭详情。
- 支持手动暂停和每命中 1、10、50、100 或 200 条自动暂停。继续时沿用原搜索条件，先展示同批次剩余的命中。暂停时可能已预读下一批。
- 每页显示 200 条。命中缓冲达到 5,000 条或估算约 16 MiB 时，如仍有数据，搜索将暂停。选择「释放结果并继续」会清空当前命中列表并保留累计计数。单条超过 512 KiB 的候选会计入未完整检查提示。

## v0.3.0

### Tính năng mới
- **Kết nối nâng cao**:
  - TLS (`rediss://`), file CA, chứng chỉ client (mTLS), tuỳ chọn bỏ kiểm tra chứng chỉ.
  - SSH tunnel (mật khẩu hoặc private key ed25519/RSA/ECDSA có passphrase), kiểm tra host key (trust on first use). TLS qua SSH kiểm tra đúng tên host thật.
  - Redis Sentinel (nhiều sentinel, tự bỏ qua sentinel chết, mật khẩu sentinel riêng).
  - Chọn DB mặc định cho từng connection và đổi DB nhanh trên status bar (kèm số key mỗi DB).
  - Form kết nối chia tab General / TLS / SSH tunnel / Advanced.
- **Chế độ chỉ đọc (safe mode)**: chặn mọi lệnh ghi ngay ở backend, kể cả trong CLI (hỏi Redis cờ `write` của lệnh). Tự bật cho connection tag đỏ hoặc tên chứa "prod".
- **Redis Streams**: xem entry mới nhất trước, phân trang, thêm/xoá entry, consumer group (pending, lag).
- **Phân tích bộ nhớ (Memory)**: quét toàn bộ keyspace kể cả cluster, gom theo prefix (tự gom ID thành `*`), top key lớn nhất, key không có TTL, xuất CSV. Chế độ nhẹ tay cho production.
- **BullMQ dashboard (Queues)**: tự tìm queue, số job theo trạng thái, xem chi tiết job/log/stacktrace; retry, promote, remove, pause/resume, clean (BullMQ 5, dùng Lua script chính thức). Bull/BullMQ cũ chỉ xem.

### Bảo mật
- Mật khẩu đã lưu được gắn với đúng server của nó; dùng cho host khác phải xác nhận bằng hộp thoại hệ điều hành.
- Truy cập keychain được tuần tự hoá (sửa lỗi Windows Credential Manager đôi khi báo mất mật khẩu khi mở nhiều connection cùng lúc).
- CLI chặn `SELECT`, `MULTI`, `SUBSCRIBE`, `MONITOR` vì làm hỏng kết nối dùng chung.

### Sửa lỗi
- Kết nối thiếu mật khẩu giờ báo lỗi NOAUTH ngay thay vì báo thành công.
- Dữ liệu Queues/Memory được làm mới khi đổi DB hoặc connection.
- Panel bên phải luôn đủ rộng ở cửa sổ nhỏ; bảng tự ẩn cột phụ khi hẹp.
- Không còn tạo trùng connection khi bấm đúp; hỏi trước khi bỏ thay đổi chưa lưu.

## v0.2.0

- Giao diện mới (theme trung tính, không gradient/glow), Connection Manager có sửa/nhân bản/test connection, modal không tự đóng khi click ra ngoài.
- Cây key ảo hoá chịu được hàng triệu key, phím tắt, menu chuột phải; search tự quét tiếp cho đến khi đủ kết quả.
- Mật khẩu lưu trong keychain của hệ điều hành; bật Content Security Policy.
- SCAN chia nhỏ có giới hạn thời gian để không chặn Redis production; nhiều sửa lỗi lõi (mất key khi scan, timeout kết nối, ký tự đặc biệt trong mật khẩu, `RENAMENX`, giữ TTL khi sửa value).

## v0.1.5

### Features & Improvements
- **Hỗ trợ Redis Cluster hoàn chỉnh**:
  - Tự động phát hiện và quét đa Master Nodes qua `CLUSTER NODES`, giải quyết triệt để vấn đề tìm kiếm bị sót key do phân vùng slot hash.
  - Tăng tốc truy vấn loại dữ liệu (`TYPE`) gấp 10x-50x bằng Redis Pipelining.
  - Hiển thị chính xác tổng số keys toàn cụm cluster qua `DBSIZE` và tổng dung lượng RAM tiêu thụ.
- **Nâng cấp Bộ tìm kiếm (Search Bar)**:
  - Bổ sung 3 chế độ tìm kiếm: **Contains** (mặc định), **Prefix**, **Exact**.
  - Tự động nhận diện wildcard `*` và `?`.
  - Khắc phục lỗi trả về rỗng khi không tìm thấy exact key.
- **Bộ công cụ Select All & Batch Actions**:
  - Master checkbox 3 trạng thái (Unchecked, Indeterminate `—`, Checked `✓`).
  - Checkbox chọn theo từng thư mục (Folder) trong Tree View.
  - Thanh thao tác hàng loạt: chọn All, None, Invert, **Copy Key Names** vào clipboard, và xóa hàng loạt với modal xác nhận.
  - Phím tắt `Ctrl+A` / `Cmd+A` để chọn toàn bộ key nhanh.
- **Tạo Key Mới (+ New Key)**:
  - Modal tạo nhanh key trực tiếp cho các kiểu dữ liệu: String, Hash, List, Set, ZSet với TTL tùy chọn.
- **Giao diện người dùng hiện đại (Modern Dark UI)**:
  - Thiết kế lại theme với phong cách neon dark tương phản cao, badge dữ liệu phát sáng, thanh trạng thái máy chủ rõ ràng.

## v0.1.4

### Features
- **Auto-Update**: Tích hợp `tauri-plugin-updater` giúp ứng dụng tự động kiểm tra và cập nhật khi có bản mới. Hiển thị thanh tiến trình tải xuống trực quan.
- **Exact & Like Mode**: Chuyển đổi linh hoạt giữa tìm chính xác và tìm kiếm theo Full SCAN (chống quá tải server).
- **Resizable Panels**: Cho phép kéo dãn Sidebar và danh sách Key giống VS Code, lưu trạng thái kích thước vào bộ nhớ.
- **Sidebar thông minh hơn**: Phân loại màu sắc theo môi trường (PROD/UAT/DEV), thẻ trạng thái kết nối trực quan.

### Bug Fixes
- **Fix tìm kiếm bị sót Key**: Thay vì dùng `SCAN` 1 batch như cũ, giờ đã chuyển sang Full SCAN cho đến `cursor = 0` đảm bảo không bị lặp hay sót key.
- **Sửa lỗi UI/UX**: Tự động ẩn nút "Scan more" khi đang trong chế độ tìm kiếm để tránh nhầm lẫn.
- **Fix đường dẫn import**: Sửa lại các đường dẫn type bị sai (`Cannot find module`).

## v0.1.2

### Bug Fixes
- **Fix duplicate saved connections**: Deduplicate theo URL thay vì ID
- **Auto-reconnect khi mở app**: Tự kết nối lại connection cuối cùng, vào thẳng giao diện chính
- **Click saved = auto-connect**: Click vào saved connection sẽ connect luôn thay vì chỉ fill form
- **Always save connection**: Mọi kết nối thành công đều được lưu lại
- **Fix folder load-more button**: Button "Show more" trong tree view folder hoạt động đúng

## v0.1.1

### Bug Fixes
- **Fix Redis Cluster connection**: Sử dụng `ClusterClient::builder()` với retry (3 lần) và timeout (5s) thay vì `ClusterClient::new()`
- **Fallback thông minh**: Nếu cluster connect thất bại → tự thử standalone, và ngược lại
- **Fix URL auth**: Xử lý đúng trường hợp URL đã chứa auth khi thêm password

## v0.1.0

### Features
- Multi-connection support (DEV, UAT, PROD) với tab switching
- Hỗ trợ Redis Standalone và Cluster (auto-detect qua dấu `,`)
- Tree View: gom nhóm key theo prefix (`:` và `.`)
- Flat View: phân trang 50 keys/page
- CRUD cho tất cả data types: String, Hash, List, Set, ZSet
- JSON syntax highlighting với Raw/Formatted toggle
- Redis CLI Console tích hợp
- Confirmation dialog cho disconnect và delete
- Search với debounce và wildcard `*`
- Saved Connections (localStorage)

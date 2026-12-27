# QQectomy — 零服务器轻量 IM（Flutter + Rust）

![QQectomy 图标](assets/branding/qqectomy_icon_256.png)

- **主力通道**：**Nostr（NIP-01 + NIP-17/NIP-59 Gift Wrap 端到端加密）** + **P2P UDP 直连**，零注册门槛、毫秒送达、支持私聊与 ≤10 人去中心化加密小群（含群主自己，未引入 MLS 前保持小群安全边界）。
- **P2P 默认开启**：不提供 UI 开关，已有活跃直连时优先直传，失败自动降级 Nostr/邮箱；会通过 STUN 探测并经 Nostr Gift Wrap 向联系人加密交换本机/公网 IP 与端口，若配置了不支持 UDP 转发的代理则自动禁止直连以防真实 IP 泄露。
- **Relay 自动重连**：Nostr 公共中继断线或半开超时后按指数退避（2s 起、封顶 60s、带抖动）自动重连并重新订阅；连接稳定 20s 以上断线时立即从初始间隔重试，订阅被中继关闭时自动重建订阅。
- **兜底通道**：**标准邮箱（IMAP/SMTP，一键预设 QQ 邮箱）**，适用于**大附件（最高 48MB）、Nostr Relay 全断线兜底、或对方未装客户端仅留邮箱**的场景；双方绑定公钥后自动端到端加密正文与附件。
- **个人与群头像**：在“我的资料”选择图片后，客户端自动中心裁剪、缩放、移除 EXIF 并压缩为 ≤28KB 方形 PNG；头像哈希与资料更新在已有 P2P 直连时优先走端到端直连，直连失败或尚未连接时走 Nostr NIP-17 端到端签名消息，初次好友邀请/接受也会携带当前头像。群主可在群资料面板设置、更换或移除群头像，变更随带签名的群状态更新广播，接收端校验群主签名、版本与 PNG 哈希；群成员也可按已知哈希向群主经 P2P 拉取，缓存未命中时显示群图标占位。当前头像固定在媒体缓存中，不随清理缓存删除；缓存未命中且已有 P2P 直连时，会自动按已知哈希向双向联系人或同群成员拉取资源所有者的当前头像，加载中或校验失败时回退首字占位，不阻塞聊天。纯邮箱联系人头像、邮箱兜底拉取与同群成员共享缓存暂未支持。
- **极致轻量设计**：
  - Rust 核心（纯 Rustls，零 OpenSSL）编译为单一 `libqqectomy_core.so`（`opt-level = "z"`, `lto = true`, `strip = true`），后台仅 2 个工作线程。
  - SQLite WAL + 2MB 页缓存上限 + 窗口分页查询（内存中每会话最多 200 条）。
  - SHA-256 内容寻址媒体缓存 + 严格 LRU 配额上限（默认 128MB，可一键清空缓存保留文字）。
- **零本地构建**：通过 GitHub Actions 云端自动完成测试、Android `arm64-v8a` Rust NDK 交叉编译与 Flutter Release APK 打包。

## 使用 GitHub Actions 云端出包

1. 在 GitHub 新建仓库并推送本目录代码：
   ```bash
   git init
   git add .
   git commit -m "Initial QQectomy (Flutter + Rust: Nostr primary + Email fallback)"
   git branch -M main
   git remote add origin https://github.com/<你的用户名>/QQectomy.git
   git push -u origin main
   ```
2. 打开 GitHub 仓库的 **Actions** 页，等待 `Build QQectomy Android arm64 APK (Flutter + Rust)` 跑完（约 4–6 分钟）。
3. 在该次运行页面底部 **Artifacts** 下载 `QQectomy-arm64-release-apk` 解压即得 `QQectomy-arm64-release.apk`。
4. 推送 `v0.1.0` 标签时会自动创建 GitHub Release 并挂载 APK。

## QQ 邮箱兜底配置（可选）

1. 登录网页版 QQ 邮箱 → **设置 → 账户** → 开启 **IMAP/SMTP 服务**，生成 **16 位授权码**（不要填 QQ 登录密码）。
2. 打开 QQectomy → 右上角 **设置** → 点击 **一键填入 QQ 邮箱参数**（自动填 `imap.qq.com:993`、`smtp.qq.com:465`），填入 QQ 邮箱地址与 16 位授权码并保存。
3. 给联系人同时填上 `npub` 与邮箱后，日常聊天默认走 Nostr；发文件附件、Relay 离线或右上角切「强制邮箱兜底」时自动走 QQ 邮箱。

## 账号模型、密钥保护与备份边界

- **无服务器根身份**：本地账号以 Nostr `secp256k1` 密钥对（`npub`/`nsec`）为根身份，不提供中心服务器找回密码；**谁持有 `nsec` 谁控制账号**，邮箱仅作为可选传输兜底通道。
- **多账号隔离**：每个账号独立存于 `accounts/<pubkey>/`，完全隔离数据库、媒体缓存、中继、邮箱配置与界面偏好（`ui_prefs.json`）。
- **敏感凭据加密保险箱**：`secret_hex` 与邮箱授权码绝不以明文存入 SQLite，统一加密存放于 `secrets.vault`（Windows 使用系统 DPAPI 保护主密钥，Android/Linux 使用私有沙箱 `0600` 加密保险箱并明示保护级别），支持可选应用锁 PIN。
- **完整加密备份（`.qqebackup`）**：仅导出 `nsec` 无法恢复聊天记录；完整迁移请使用「导出完整加密备份（`.qqebackup`）」（PBKDF2-HMAC-SHA256 + XChaCha20-Poly1305 认证加密，导入前预览并防静默覆盖）。
- **多设备边界**：首版将同一 `nsec` 导入多台设备仅视为手工同步用法，暂不提供设备列表、撤销或远程踢出；本地删除账号不会清除公共 Relay、对方设备或邮箱中的历史副本。
